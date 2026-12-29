//! Non-editable block inlays for the verified semantic snapshot. One sparse
//! vertical map is shared by the renderer, scrolling and source navigation.
use eframe::egui::{self, CursorIcon, FontId, Id, Pos2, Rect, Sense, Ui, pos2, vec2};
use msstudio_app::workspace::HoconUsageLenses;
use std::{
    ops::Range,
    sync::{Arc, Mutex, Weak},
};

use super::{
    code_vision_popup, folding, links, surface,
    typography::Typography,
    viewport::{self, VisualLine, row_geometry::Geometry},
};
use crate::{
    localization::Key,
    presentation::{Action, EditorDocument},
    ui::{Studio, action_popup, widgets::color},
};

#[derive(Clone)]
struct Cached {
    owner: Id,
    snapshot: Weak<HoconUsageLenses>,
    folds: Option<Weak<msstudio::folding::FoldProjection>>,
    height: u32,
    geometry: Option<Arc<Mutex<Geometry>>>,
}
fn cache_key() -> Id {
    Id::unique("active-usage-lens-geometry")
}
pub(super) fn release(data: &mut egui::util::IdTypeMap, owner: Id) {
    if data
        .get_temp::<Cached>(cache_key())
        .is_some_and(|c| c.owner == owner)
    {
        data.remove::<Cached>(cache_key());
    }
}

pub(super) fn geometry(
    ui: &Ui,
    owner: Id,
    active: &EditorDocument,
    enabled: bool,
) -> Option<Arc<Mutex<Geometry>>> {
    let source = enabled
        .then(|| active.document.hocon_usage_lenses())
        .flatten();
    let Some(source) = source else {
        ui.ctx().data_mut(|d| d.remove::<Cached>(cache_key()));
        return None;
    };
    let text = Typography::from_context(ui.ctx()).line_height();
    let folds = folding::projection(active);
    let weak = folds.map(Arc::downgrade);
    let snapshot = Arc::downgrade(source);
    if let Some(cache) = ui.ctx().data(|d| d.get_temp::<Cached>(cache_key()))
        && cache.owner == owner
        && cache.height == text.to_bits()
        && cache.snapshot.ptr_eq(&snapshot)
        && folding::same_projection(&cache.folds, &weak)
    {
        return cache.geometry;
    }
    let mut anchors = Vec::new();
    for (i, d) in source.declarations.iter().enumerate() {
        if (!(source.complete && d.complete) && d.usages.is_empty())
            || folds.is_some_and(|f| f.hidden_at(d.range.start).is_some())
        {
            continue;
        }
        let row = folding::visual(active, d.line);
        if folding::physical(active, row) != d.line
            || anchors.last().is_some_and(|&(r, _)| r == row)
        {
            continue;
        }
        anchors.push((row, i));
    }
    let geometry = (!anchors.is_empty()).then(|| {
        Arc::new(Mutex::new(Geometry::above(
            folding::row_count(active),
            text,
            text,
            anchors,
        )))
    });
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            cache_key(),
            Cached {
                owner,
                snapshot,
                folds: weak,
                height: text.to_bits(),
                geometry: geometry.clone(),
            },
        )
    });
    geometry
}

pub(super) fn ordinal(active: &EditorDocument, range: &Range<usize>) -> Option<usize> {
    let ds = &active.document.hocon_usage_lenses()?.declarations;
    let i = ds.partition_point(|d| d.range.start < range.start);
    ds.get(i).filter(|d| &d.range == range).map(|_| i)
}

pub(super) fn definition_hit<'a>(
    active: &'a EditorDocument,
    visual: &VisualLine,
    origin: Pos2,
    clip: Rect,
    at: Pos2,
) -> Option<links::LinkHit<'a>> {
    if !clip.contains(at) {
        return None;
    }
    let ds = &active.document.hocon_usage_lenses()?.declarations;
    let (near, _) = visual.hit(at, origin);
    let i = ds.partition_point(|d| d.range.end < near);
    ds[i..]
        .iter()
        .take_while(|d| d.range.start <= near)
        .find_map(|d| folding::link_hit(visual, std::slice::from_ref(&d.range), origin, clip, at))
}

/// The hit is the rendered label, not a row-wide button. Draw and hit clipping
/// are both restricted to the editor so sticky rows and gutters remain owners.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    studio: &Studio,
    ui: &mut Ui,
    active: &EditorDocument,
    owner: Id,
    ordinal: usize,
    h: f32,
    visual: &VisualLine,
    cell: f32,
    surface: &mut surface::Surface<'_>,
    actions: &mut Vec<Action>,
) {
    let (band, _) = viewport::document_row(ui, 0., h, Sense::hover());
    let Some(source) = active.document.hocon_usage_lenses() else {
        return;
    };
    let Some(d) = source.declarations.get(ordinal) else {
        return;
    };
    let line = active.document.line(d.line);
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let byte = active.document.line_range(d.line).start + indent;
    let Some(dx) = visual.source_caret_x(byte, indent + 1, cell) else {
        return;
    };
    let label = if source.complete && d.complete {
        code_vision_popup::label(studio.localization, d.usages.len())
    } else {
        code_vision_popup::partial_label(studio.localization, d.usages.len())
    };
    let font = FontId::proportional((Typography::from_context(ui.ctx()).font_size() - 1.).max(1.));
    let idle = color(studio.palette.editor.usage_lens);
    let link = color(studio.palette.editor.usage_lens_hover);
    let galley = ui.painter().layout_no_wrap(label, font, idle);
    let rect = Rect::from_min_size(pos2(band.left() + dx, band.top()), vec2(galley.size().x, h));
    let id = owner.with(("hocon-usage-lens", d.range.start, source.stamp));
    let label_btn = ui.interact(rect.intersect(ui.clip_rect()), id, Sense::click());
    surface.fold_control(&label_btn);
    let shifted = ui.input(|i| i.modifiers.shift);
    let hovered = label_btn.hovered() && !shifted;
    let pos = pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
    let baseline = galley.rows.first().and_then(|row| {
        row.glyphs
            .first()
            .map(|glyph| pos.y + row.pos.y + glyph.pos.y)
    });
    ui.painter()
        .galley_with_override_text_color(pos, galley, if hovered { link } else { idle });
    if hovered {
        if let Some(baseline) = baseline {
            let paint = ui.painter();
            let y = paint.round_to_pixel_center(baseline + 1.);
            paint.hline(
                rect.x_range(),
                y,
                egui::Stroke::new(1. / ui.pixels_per_point(), link),
            );
        }
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if let Some(action) = action_popup::context_menu(
        &label_btn,
        action_popup::Trigger::Widget,
        studio.palette,
        || {
            vec![
                action_popup::Entry::command(
                    studio.localization.text(Key::CodeVisionHide),
                    Action::HideHoconUsageLenses,
                ),
                action_popup::Entry::command(
                    studio.localization.text(Key::CodeVisionHideAll),
                    Action::HideAllCodeVision,
                ),
                action_popup::Entry::command(
                    studio.localization.text(Key::CodeVisionSettings),
                    Action::OpenSettings,
                ),
            ]
        },
    ) {
        actions.push(action);
    }
    if !shifted && label_btn.clicked() {
        code_vision_popup::activate(
            ui,
            owner,
            active,
            ordinal,
            label_btn
                .interact_pointer_pos()
                .unwrap_or(rect.left_bottom()),
            actions,
        );
    }
}
