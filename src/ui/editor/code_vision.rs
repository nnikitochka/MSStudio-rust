//! Неизменяемые подписи и единая разреженная геометрия для текста и прокрутки.
//! Временно перенесённая подпись видна, но не открывает устаревшие ссылки.
use eframe::egui::{self, CursorIcon, FontId, Id, Pos2, Rect, Sense, Ui, pos2, vec2};
use msstudio_app::workspace::{HoconUsageLabel, HoconUsageLenses};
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
    snapshot: LensPin,
    folds: Option<Weak<msstudio::folding::FoldProjection>>,
    height: u32,
    row_count: usize,
    geometry: Option<Arc<Mutex<Geometry>>>,
}

#[derive(Clone)]
struct LensPin {
    exact: Option<Weak<HoconUsageLenses>>,
    pending: Option<Weak<Vec<HoconUsageLabel>>>,
}

impl LensPin {
    fn same(&self, other: &Self) -> bool {
        fn same<T>(left: &Option<Weak<T>>, right: &Option<Weak<T>>) -> bool {
            match (left, right) {
                (Some(left), Some(right)) => left.ptr_eq(right),
                (None, None) => true,
                _ => false,
            }
        }
        same(&self.exact, &other.exact) && same(&self.pending, &other.pending)
    }
}

struct LensSource<'a> {
    exact: Option<&'a Arc<HoconUsageLenses>>,
    pending: Option<&'a Arc<Vec<HoconUsageLabel>>>,
}

impl<'a> LensSource<'a> {
    fn new(active: &'a EditorDocument) -> Option<Self> {
        let exact = active.document.hocon_usage_lenses();
        let pending = active.document.pending_hocon_usage_labels();
        (exact.is_some() || pending.is_some()).then_some(Self { exact, pending })
    }

    fn pin(&self) -> LensPin {
        LensPin {
            exact: self.exact.map(Arc::downgrade),
            pending: self.pending.map(Arc::downgrade),
        }
    }

    fn exact_count(&self) -> usize {
        self.exact.map_or(0, |source| source.declarations.len())
    }

    fn label(&self, ordinal: usize) -> Option<(HoconUsageLabel, Option<u64>)> {
        if let Some(index) = ordinal.checked_sub(self.exact_count()) {
            return self.pending?.get(index).cloned().map(|label| (label, None));
        }
        let source = self.exact?;
        HoconUsageLabel::from_declaration(source.declarations.get(ordinal)?, source.complete)
            .map(|label| (label, Some(source.stamp)))
    }

    fn ordinals(&self) -> impl Iterator<Item = usize> + '_ {
        let (mut current, mut pending) = (0, 0);
        let exact_count = self.exact_count();
        // Линейное слияние в физическом порядке, без второго массива.
        std::iter::from_fn(move || {
            let exact = self
                .exact
                .and_then(|source| source.declarations.get(current));
            let old = self.pending.and_then(|source| source.get(pending));
            match (exact, old) {
                (None, None) => None,
                (exact, Some(old))
                    if exact.is_none_or(|d| {
                        (old.range.start, old.range.end) <= (d.range.start, d.range.end)
                    }) =>
                {
                    if exact.is_some_and(|d| old.range == d.range) {
                        current += 1;
                    }
                    pending += 1;
                    Some(exact_count + pending - 1)
                }
                (Some(_), _) => {
                    current += 1;
                    Some(current - 1)
                }
                (None, Some(_)) => unreachable!("выбрана временная подпись"),
            }
        })
    }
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
    let source = enabled.then(|| LensSource::new(active)).flatten();
    let Some(source) = source else {
        ui.ctx().data_mut(|d| d.remove::<Cached>(cache_key()));
        return None;
    };
    let text = Typography::from_context(ui.ctx()).line_height();
    let folds = folding::projection(active);
    let weak = folds.map(Arc::downgrade);
    let snapshot = source.pin();
    let row_count = folding::row_count(active);
    if let Some(cache) = ui.ctx().data(|d| d.get_temp::<Cached>(cache_key()))
        && cache.owner == owner
        && cache.height == text.to_bits()
        && cache.row_count == row_count
        && cache.snapshot.same(&snapshot)
        && folding::same_projection(&cache.folds, &weak)
    {
        return cache.geometry;
    }
    let mut anchors = Vec::new();
    for i in source.ordinals() {
        let Some((d, _)) = source.label(i) else {
            continue;
        };
        if folds.is_some_and(|f| f.hidden_at(d.range.start).is_some()) {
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
    let geometry = (!anchors.is_empty())
        .then(|| Arc::new(Mutex::new(Geometry::above(row_count, text, text, anchors))));
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            cache_key(),
            Cached {
                owner,
                snapshot,
                folds: weak,
                height: text.to_bits(),
                row_count,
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

/// Подпись перехватывает мышь только в границах текста и видимой области.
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
    let Some((d, stamp)) = LensSource::new(active).and_then(|source| source.label(ordinal)) else {
        return;
    };
    let line = active.document.line(d.line);
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let byte = active.document.line_range(d.line).start + indent;
    let Some(dx) = visual.source_caret_x(byte, indent + 1, cell) else {
        return;
    };
    let label = if d.complete {
        code_vision_popup::label(studio.localization, d.count)
    } else {
        code_vision_popup::partial_label(studio.localization, d.count)
    };
    let font = FontId::proportional((Typography::from_context(ui.ctx()).font_size() - 1.).max(1.));
    let idle = color(studio.palette.editor.usage_lens);
    let link = color(studio.palette.editor.usage_lens_hover);
    let galley = ui.painter().layout_no_wrap(label, font, idle);
    let rect = Rect::from_min_size(pos2(band.left() + dx, band.top()), vec2(galley.size().x, h));
    let id = owner.with(("hocon-usage-lens", d.range.start, d.range.end));
    let label_btn = ui.interact(rect.intersect(ui.clip_rect()), id, Sense::click());
    surface.fold_control(&label_btn);
    let shifted = ui.input(|i| i.modifiers.shift);
    // Анализ не меняет цвет под неподвижной мышью; только переход ждёт
    // подтверждённый снимок. Кнопка не отправляет команду со старым адресом.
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
    if stamp.is_some() && !shifted && label_btn.clicked() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_app::workspace::{HoconUsageDeclaration, HoconUsageSite};
    use std::path::Path;

    #[test]
    fn mixed_lenses_keep_document_order_and_do_not_activate_provisional_rows() {
        let path = Path::new("source.conf");
        let declaration = |at, count| HoconUsageDeclaration {
            complete: false,
            range: at..at + 1,
            line: at,
            usages: (0..count)
                .map(|_| HoconUsageSite::fixture(path, at, 0, "x", 0..1))
                .collect(),
        };
        let exact = Arc::new(HoconUsageLenses {
            stamp: 17,
            path: Arc::from(path),
            declarations: vec![
                declaration(2, 1),
                declaration(10, 1),
                declaration(20, 0),
                declaration(25, 2),
            ],
            complete: false,
            declarations_complete: true,
        });
        let pending = Arc::new(
            [0, 10, 15, 20]
                .map(|at| HoconUsageLabel {
                    range: at..at + 1,
                    line: at,
                    count: 8,
                    complete: true,
                })
                .to_vec(),
        );
        let source = LensSource {
            exact: Some(&exact),
            pending: Some(&pending),
        };
        let actual: Vec<_> = source
            .ordinals()
            .filter_map(|ordinal| source.label(ordinal))
            .map(|(label, stamp)| (label.range.start, label.count, stamp))
            .collect();
        assert_eq!(
            actual,
            [
                (0, 8, None),
                (2, 1, Some(17)),
                (10, 8, None),
                (15, 8, None),
                (20, 8, None),
                (25, 2, Some(17)),
            ]
        );
    }
}
