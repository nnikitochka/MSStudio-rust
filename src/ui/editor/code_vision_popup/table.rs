//! Виртуальная таблица Show Usages. Полный текст/файлы здесь не читаются.
use super::*;
use crate::{
    presentation::Icon,
    theme::{Palette, metrics},
    ui::{icons::glyph, scroll::IslandScrollArea, widgets::color},
};
use eframe::egui::{
    Align2, Color32, CursorIcon, FontFamily, FontId, Frame, PopupCloseBehavior, RectAlign, Resize,
    ScrollArea, Sense, Stroke, TextFormat, Vec2, pos2, text::LayoutJob, vec2,
};

pub(super) const ROW: f32 = 24.;
const HEADER: f32 = 42.;
const TOOLS: f32 = 38.;
const FOOTER: f32 = 36.;
pub(super) const CHROME: f32 = HEADER + TOOLS + FOOTER + 6.;

pub(super) fn show(
    studio: &Studio,
    ui: &mut Ui,
    active: &EditorDocument,
    snap: &HoconUsageLenses,
    def: &HoconUsageDeclaration,
    state: &mut Table,
    keyboard_used: bool,
) -> Option<usize> {
    let owner = state.owner;
    let ctx = ui.ctx().clone();
    let palette = studio.palette;
    let lang = studio.localization;
    let screen = ctx.content_rect();
    let size = screen.size().max(Vec2::splat(1.));
    let width = 612_f32.min(size.x);
    let preview_space = if state.preview { 80. } else { 0. };
    let default_height =
        (CHROME + (state.rows.len().clamp(1, 12) as f32) * ROW + preview_space).min(size.y);
    // Как JBPopup: точка клика сохраняется, пока окно не упирается в край экрана.
    let anchor = pos2(
        state.anchor.x.clamp(
            screen.left(),
            (screen.right() - state.rect.map_or(width, |r| r.width())).max(screen.left()),
        ),
        state.anchor.y.clamp(
            screen.top(),
            (screen.bottom() - state.rect.map_or(default_height, |r| r.height())).max(screen.top()),
        ),
    );
    let mut accepted = None;
    let popup = Popup::new(popup_id(owner), ctx.clone(), anchor, ui.layer_id())
        .anchor_widget(owner)
        .open_memory(None)
        .align(RectAlign::BOTTOM_START)
        .align_alternatives(&[])
        .close_behavior(if state.scope_open {
            PopupCloseBehavior::IgnoreClicks
        } else {
            PopupCloseBehavior::CloseOnClickOutside
        })
        .width(width)
        .frame(
            Frame::new()
                .fill(color(palette.popup))
                .stroke(Stroke::new(1., color(palette.outline)))
                .shadow(ui.style().visuals.popup_shadow),
        );
    let shown = popup.show(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        // Размер можно менять штатным grip, заголовок — перетаскивать.
        Resize::default()
            .id(slot().with(("size", state.preview)))
            .resizable(true)
            .with_stroke(false)
            .min_size(vec2(255., CHROME + ROW + preview_space * 0.5).min(size))
            .max_size(size)
            .default_size(vec2(width, default_height))
            .show(ui, |ui| {
                let w = ui.available_width();
                let available = ui.available_height();
                let (header, drag) = ui.allocate_exact_size(vec2(w, HEADER), Sense::drag());
                if drag.dragged() {
                    state.anchor = anchor + drag.drag_delta();
                }
                let name = active
                    .document
                    .text
                    .get(def.range.clone())
                    .unwrap_or_default();
                let title = lang.text(Label::CodeVisionTitle).replace("{name}", name);
                let summary = if snap.complete && def.complete {
                    label(lang, def.usages.len())
                } else {
                    partial_label(lang, def.usages.len())
                };
                let summary_rect = ui.painter().text(
                    header.right_center() - vec2(16., 0.),
                    Align2::RIGHT_CENTER,
                    summary,
                    FontId::proportional(metrics::SMALL_SIZE),
                    color(palette.muted),
                );
                ui.painter()
                    .with_clip_rect(
                        header
                            .with_max_x(summary_rect.left() - 8.)
                            .intersect(ui.clip_rect()),
                    )
                    .text(
                        header.left_center() + vec2(20., 0.),
                        Align2::LEFT_CENTER,
                        title,
                        FontId::proportional(metrics::BODY_SIZE),
                        color(palette.primary),
                    );
                separator(ui, header, palette);
                let (toolbar, _) = ui.allocate_exact_size(vec2(w, TOOLS), Sense::hover());
                let mut cursor = toolbar.left_center() + vec2(10., 0.);
                let preview_tip = lang.text(Label::CodeVisionPreview);
                let (button, hit) = tool(
                    ui,
                    palette,
                    owner.with("usage-preview"),
                    cursor,
                    Icon::Panel,
                    state.preview,
                    preview_tip,
                );
                if hit {
                    state.preview = !state.preview;
                    ctx.data_mut(|data| data.insert_temp(slot().with("preview"), state.preview));
                }
                cursor.x = button.right() + 8.;
                let current = lang.text(Label::CodeVisionCurrentFile);
                let project = lang.text(Label::CodeVisionScope);
                let scope = if state.current_file { current } else { project };
                let region =
                    Rect::from_center_size(pos2(cursor.x + 71., cursor.y), vec2(142., 28.))
                        .intersect(toolbar);
                let response = ui
                    .interact(region, owner.with("usage-scope"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if response.hovered() {
                    ui.painter().rect_filled(region, 4., color(palette.hover));
                }
                ui.painter()
                    .with_clip_rect(region.intersect(ui.clip_rect()))
                    .text(
                        region.left_center() + vec2(5., 0.),
                        Align2::LEFT_CENTER,
                        scope,
                        FontId::proportional(metrics::BODY_SIZE),
                        color(palette.primary),
                    );
                glyph(
                    ui.painter(),
                    Icon::ChevronDown,
                    region.right_center() - vec2(9., 0.),
                    12.,
                    palette.icon,
                );
                // Вложенный egui Popup владеет клавиатурой, не закрывая Show Usages.
                if response.clicked() {
                    state.scope_open = !state.scope_open;
                }
                let scope_choice = Popup::from_response(&response)
                    .open_bool(&mut state.scope_open)
                    .align(RectAlign::BOTTOM_START)
                    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        let mut selected = None;
                        for (value, text) in [(false, project), (true, current)] {
                            if ui
                                .selectable_label(state.current_file == value, text)
                                .clicked()
                            {
                                selected = Some(value);
                            }
                        }
                        selected
                    })
                    .and_then(|r| r.inner);
                if let Some(value) = scope_choice {
                    state.scope_open = false;
                    state.current_file = value;
                    state.rows = rows(&def.usages, value.then_some(snap.path.as_ref()));
                    state.selected = 0;
                    state.follow = true;
                }
                separator(ui, toolbar, palette);
                let keep_preview = state.preview && available > CHROME + ROW + 38.;
                let preview_height = if keep_preview {
                    (available * 0.25).clamp(38., 92.)
                } else {
                    0.
                };
                let list_height = (available - CHROME - preview_height).max(ROW.min(available));
                ui.add_space(4.);
                let mut scroll = ScrollArea::vertical()
                    .id_salt(owner.with("usage-list"))
                    .min_scrolled_height(list_height)
                    .max_height(list_height)
                    .auto_shrink([false, false])
                    .animated(false);
                if state.follow {
                    let top = state.selected as f32 * ROW;
                    let next = if top < state.offset {
                        top
                    } else {
                        (top + ROW - list_height).max(state.offset)
                    };
                    scroll = scroll.vertical_scroll_offset(next);
                    state.follow = false;
                }
                let mut scroll_result = None;
                if state.rows.is_empty() {
                    let (r, _) = ui.allocate_exact_size(vec2(w, list_height), Sense::hover());
                    ui.painter().text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        lang.text(Label::CodeVisionNone),
                        FontId::proportional(metrics::BODY_SIZE),
                        color(palette.muted),
                    );
                } else {
                    let list = scroll.show_island_rows(ui, ROW, state.rows.len(), |ui, row_ids| {
                        let moving =
                            !keyboard_used && ui.input(|i| i.pointer.delta() != Vec2::ZERO);
                        // Сначала регистрируем попадания мыши всех видимых
                        // строк, затем рисуем единственный выбранный фон.
                        // Если мышь выбирает строку ниже старой, обе не
                        // должны выглядеть выбранными даже на один кадр.
                        let mut visible = Vec::with_capacity(row_ids.len());
                        for idx in row_ids {
                            let site_id = state.rows[idx];
                            let (r, response) =
                                ui.allocate_exact_size(vec2(w, ROW), Sense::click());
                            if (!state.preview && moving && response.hovered())
                                || response.clicked()
                            {
                                state.selected = idx;
                            }
                            if (!state.preview && response.clicked())
                                || (state.preview && response.double_clicked())
                            {
                                accepted = Some(site_id);
                            }
                            visible.push((idx, r));
                        }
                        for (idx, rect) in visible {
                            paint_row(
                                ui,
                                rect,
                                &def.usages[state.rows[idx]],
                                idx == state.selected,
                                palette,
                            );
                        }
                    });
                    scroll_result = Some(list.state.clamped_offset().y);
                }
                if let Some(y) = scroll_result {
                    state.offset = y;
                }
                let selected = state.rows.get(state.selected).map(|&i| &def.usages[i]);
                if keep_preview {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, preview_height), Sense::hover());
                    ui.painter().hline(
                        rect.x_range(),
                        rect.top(),
                        Stroke::new(1., color(palette.outline)),
                    );
                    if let Some(site) = selected {
                        let p = ui
                            .painter()
                            .with_clip_rect(rect.shrink(5.).intersect(ui.clip_rect()));
                        let galley = highlight(ui, site, true, palette);
                        p.galley(
                            rect.left_center() + vec2(12., -galley.size().y * 0.5),
                            galley,
                            color(palette.primary),
                        );
                    }
                }
                let (foot, _) = ui.allocate_exact_size(vec2(w, FOOTER), Sense::hover());
                let footer = if !state.query.is_empty() {
                    lang.text(Label::CodeVisionSearch)
                        .replace("{query}", &state.query)
                } else if !(snap.complete && def.complete) {
                    lang.text(Label::CodeVisionIncomplete).into()
                } else {
                    selected
                        .map(|s| s.path.to_string_lossy().into_owned())
                        .unwrap_or_default()
                };
                ui.painter()
                    .with_clip_rect(foot.shrink2(vec2(10., 0.)).intersect(ui.clip_rect()))
                    .text(
                        foot.left_center() + vec2(12., 0.),
                        Align2::LEFT_CENTER,
                        footer,
                        FontId::proportional(metrics::SMALL_SIZE),
                        color(palette.muted),
                    );
            });
    });
    state.rect = shown.map(|r| r.response.rect);
    accepted
}

fn separator(ui: &Ui, rect: Rect, palette: &Palette) {
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1., color(palette.outline)),
    );
}
fn tool(
    ui: &Ui,
    palette: &Palette,
    id: Id,
    at: Pos2,
    icon: Icon,
    on: bool,
    tip: &str,
) -> (Rect, bool) {
    let r = Rect::from_center_size(at + vec2(14., 0.), vec2(28., 24.));
    let response = ui
        .interact(r, id, Sense::click())
        .on_hover_text(tip)
        .on_hover_cursor(CursorIcon::PointingHand);
    if on || response.hovered() {
        ui.painter().rect_filled(
            r,
            4.,
            color(if on {
                palette.toolbar_pressed
            } else {
                palette.toolbar_hover
            }),
        );
    }
    glyph(ui.painter(), icon, r.center(), 16., palette.icon);
    (r, response.clicked())
}
fn highlight(ui: &Ui, site: &HoconUsageSite, mono: bool, palette: &Palette) -> Arc<egui::Galley> {
    let s = site.preview.as_ref();
    let mut job = LayoutJob::default();
    let normal = TextFormat::simple(
        if mono {
            FontId::monospace(metrics::BODY_SIZE)
        } else {
            FontId::proportional(metrics::BODY_SIZE)
        },
        color(palette.primary),
    );
    if let (Some(a), Some(b), Some(c)) = (
        s.get(..site.preview_match.start),
        s.get(site.preview_match.clone()),
        s.get(site.preview_match.end..),
    ) {
        job.append(a, 0., normal.clone());
        job.append(
            b,
            0.,
            TextFormat::simple(
                FontId::new(
                    metrics::BODY_SIZE,
                    FontFamily::Name("inter-reference-bold".into()),
                ),
                color(palette.primary),
            ),
        );
        job.append(c, 0., normal);
    } else {
        job.append(s, 0., normal);
    }
    ui.fonts_mut(|f| f.layout_job(job))
}
fn paint_row(ui: &Ui, r: Rect, site: &HoconUsageSite, selected: bool, palette: &Palette) {
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    if selected {
        painter.rect_filled(r.shrink2(vec2(8., 0.)), 4., color(palette.selection));
    }
    let pos = r.left_center();
    glyph(&painter, Icon::File, pos + vec2(26., 0.), 14., palette.icon);
    let name = site.path.file_name().unwrap_or_default().to_string_lossy();
    let path_end = (r.left() + r.width() * 0.32).min(r.left() + 248.);
    painter
        .with_clip_rect(painter.clip_rect().with_max_x(path_end - 5.))
        .text(
            pos + vec2(38., 0.),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(metrics::BODY_SIZE),
            color(palette.primary),
        );
    let line = pos2(path_end, pos.y);
    let label = painter.text(
        line,
        Align2::LEFT_CENTER,
        (site.line + 1).to_string(),
        FontId::proportional(metrics::BODY_SIZE),
        color(palette.muted),
    );
    let at = pos2(label.right() + 22., pos.y);
    let galley = highlight(ui, site, false, palette);
    painter
        .with_clip_rect(painter.clip_rect().shrink2(vec2(8., 0.)))
        .galley(at - vec2(0., galley.size().y * 0.5), galley, Color32::WHITE);
}
