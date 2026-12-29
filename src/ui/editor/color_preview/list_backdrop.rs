//! Одна прямоугольная подложка для соседних элементов доказанного списка.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use eframe::egui::{Color32, Context, CornerRadius, Id, Rect, Shape, epaint::RectShape};
use msstudio::editor_engine::Revision;

const INSET: f32 = 2.;
const RADIUS: u8 = 4;
const CAP_HEIGHT: f32 = INSET + RADIUS as f32;
const MAX_MEASURED: usize = 16;

pub(in crate::ui::editor) fn inset(mark: Rect, row: Rect) -> Rect {
    mark.with_min_y(row.top() + INSET)
        .with_max_y(row.bottom() - INSET)
}

pub(in crate::ui::editor) fn tint() -> Color32 {
    let palette = crate::theme::ISLAND_DARK;
    let (background, foreground) = (
        crate::ui::widgets::color(palette.island),
        crate::ui::widgets::color(palette.editor.text),
    );
    let mix = |a: u8, b: u8| (f32::from(a) * 0.92 + f32::from(b) * 0.08).round() as u8;
    Color32::from_rgb(
        mix(background.r(), foreground.r()),
        mix(background.g(), foreground.g()),
        mix(background.b(), foreground.b()),
    )
}

pub(in crate::ui::editor) fn pill(rect: Rect, tint: Color32) -> Shape {
    RectShape::filled(rect, CornerRadius::same(RADIUS), tint).into()
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) struct Mark {
    pub display: usize,
    pub list: super::ListKey,
    pub row: Rect,
    pub edges: (f32, f32),
    pub has_preview: bool,
}

impl Mark {
    fn joins(self, next: Self) -> bool {
        self.list.revision == next.list.revision
            && self.list.member.list_start == next.list.member.list_start
            && self.list.member.next_item_start == Some(next.list.member.item_start)
            && self.display + 1 == next.display
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) struct Measure {
    pub first: usize,
    pub last: usize,
    pub left: f32,
    pub right: f32,
    pub has_preview: bool,
}

impl Measure {
    pub(in crate::ui::editor) fn new(
        index: usize,
        (left, right): (f32, f32),
        has_preview: bool,
    ) -> Self {
        Self {
            first: index,
            last: index,
            left,
            right,
            has_preview,
        }
    }

    pub(in crate::ui::editor) fn merge(self, next: Self) -> Self {
        Self {
            first: self.first.min(next.first),
            last: self.last.max(next.last),
            left: self.left.min(next.left),
            right: self.right.max(next.right),
            has_preview: self.has_preview || next.has_preview,
        }
    }
    pub(in crate::ui::editor) fn aligned(self, next: Self) -> Self {
        let left = self.left.max(next.left);
        let width = (self.right - self.left).max(next.right - next.left);
        Self {
            first: self.first.min(next.first),
            last: self.last.max(next.last),
            left,
            right: left + width,
            has_preview: self.has_preview || next.has_preview,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui::editor) struct Stamp {
    pub owner: Id,
    pub revision: Revision,
    pub preview_epoch: (u64, u64),
    pub dpi: u32,
    pub font: u32,
    pub folds: usize,
}

impl Stamp {
    pub(in crate::ui::editor) fn same_layout(self, mut previous: Self) -> bool {
        // Публикация новых видимых строк той же ревизии не меняет шрифт
        // или исходную структуру. Для большой группы сохраняем нижний предел.
        previous.preview_epoch.1 = self.preview_epoch.1;
        self == previous
    }
}

#[derive(Clone, Copy)]
struct Measurement {
    stamp: Stamp,
    result: Option<Measure>,
    floor: Option<Measure>,
}

struct Measured {
    owner: Id,
    groups: BTreeMap<u32, Measurement>,
}

pub(in crate::ui::editor) fn measured(
    ctx: &Context,
    stamp: Stamp,
    list: u32,
    visual_pending: bool,
    measure: impl FnOnce() -> Option<(Measure, bool)>,
) -> Option<Measure> {
    let cache = ctx.data_mut(|data| {
        data.get_temp_mut_or_insert_with(Id::unique("list-backdrop-extent"), || {
            Arc::new(Mutex::new(Measured {
                owner: stamp.owner,
                groups: BTreeMap::new(),
            }))
        })
        .clone()
    });
    let mut measured = cache.lock().unwrap();
    if measured.owner != stamp.owner {
        measured.owner = stamp.owner;
        measured.groups.clear();
    }
    let previous = measured.groups.get(&list).copied();
    if visual_pending {
        // Устаревший элемент может только пользоваться уже вычисленным
        // габаритом своей ревизии. Он не переизмеряет новую структуру и
        // не перекрывает уже опубликованную текущую геометрию группы.
        return previous
            .filter(|value| stamp.same_layout(value.stamp))
            .and_then(|value| value.result);
    }
    if let Some(previous) = previous
        && previous.stamp == stamp
    {
        return previous.result;
    }
    let prior_floor = previous
        .filter(|value| stamp.same_layout(value.stamp))
        .and_then(|value| value.floor);
    let mut floor = None;
    let result = measure().map(|(value, exact)| {
        if exact {
            value
        } else {
            let value = prior_floor.map_or(value, |previous| previous.aligned(value));
            floor = Some(value);
            value
        }
    });
    if measured.groups.len() == MAX_MEASURED && !measured.groups.contains_key(&list) {
        measured.groups.clear();
    }
    measured.groups.insert(
        list,
        Measurement {
            stamp,
            result,
            floor,
        },
    );
    result
}

pub(in crate::ui::editor) fn measure_all(
    key: super::ListKey,
    doc: &crate::workspace::PreviewText,
    mut row: impl FnMut(usize) -> Option<(super::ListKey, bool, usize)>,
    mut edges: impl FnMut(usize, std::ops::Range<usize>) -> Option<(f32, f32)>,
) -> Option<Measure> {
    let bounds = key.bounds(doc);
    if bounds.len() > super::MAX_ROWS {
        return None;
    }
    let mut members = Vec::new();
    let mut list_previous = None::<super::ListKey>;
    for physical in bounds {
        let Some((next, has_preview, display)) = row(physical) else {
            continue;
        };
        if next.member.list_start != key.member.list_start || next.revision != key.revision {
            continue;
        }
        // Не принимаем недоступный, сложный или вложенный элемент за
        // незаметную щель. В смешанном списке есть только локальные группы.
        if list_previous.map_or(
            next.member.first_item_start != next.member.item_start,
            |previous| previous.member.next_item_start != Some(next.member.item_start),
        ) {
            return None;
        }
        list_previous = Some(next);
        members.push((display, next.range(doc, physical), has_preview));
    }
    if list_previous?.member.next_item_start.is_some()
        || !members.iter().any(|&(_, _, has_preview)| has_preview)
    {
        return None;
    }
    let mut measure = None::<Measure>;
    for (display, literal, has_preview) in members {
        let member = Measure::new(display, edges(display, literal)?, has_preview);
        measure = Some(measure.map_or(member, |prior| prior.aligned(member)));
    }
    measure
}

struct Run {
    first: Mark,
    last: Mark,
    width: Measure,
}

#[derive(Default)]
pub(in crate::ui::editor) struct Backdrops {
    run: Option<Run>,
    shapes: Vec<Shape>,
    revealed: [Option<usize>; 2],
}

impl Backdrops {
    pub(in crate::ui::editor) fn new(revealed: [Option<usize>; 2]) -> Self {
        Self {
            revealed,
            ..Self::default()
        }
    }

    fn extends_before(&self, first: usize) -> bool {
        first
            .checked_sub(1)
            .is_none_or(|previous| !self.revealed.contains(&Some(previous)))
    }

    fn extends_after(&self, last: usize) -> bool {
        !self.revealed.contains(&last.checked_add(1))
    }

    pub(in crate::ui::editor) fn push(
        &mut self,
        next: Mark,
        drawn: &std::ops::Range<usize>,
        clip: Rect,
        extent: &mut impl FnMut(super::ListKey) -> Option<Measure>,
    ) {
        let measure = Measure::new(next.display, next.edges, next.has_preview);
        if let Some(run) = &mut self.run
            && run.last.joins(next)
        {
            run.last = next;
            run.width = run.width.merge(measure);
        } else {
            self.close(drawn, clip, extent);
            self.run = Some(Run {
                first: next,
                last: next,
                width: measure,
            });
        }
    }

    pub(in crate::ui::editor) fn finish(
        mut self,
        drawn: &std::ops::Range<usize>,
        clip: Rect,
        extent: &mut impl FnMut(super::ListKey) -> Option<Measure>,
    ) -> Shape {
        self.close(drawn, clip, extent);
        Shape::Vec(self.shapes)
    }

    fn close(
        &mut self,
        drawn: &std::ops::Range<usize>,
        clip: Rect,
        extent: &mut impl FnMut(super::ListKey) -> Option<Measure>,
    ) {
        let Some(run) = self.run.take() else {
            return;
        };
        let measured = extent(run.first.list).map_or(run.width, |extra| run.width.merge(extra));
        if !measured.has_preview {
            return;
        }
        let top = run.first.row.top() + INSET;
        let bottom = run.last.row.bottom() - INSET;
        // Кромка за границей viewport не превращается в видимый угол
        // посреди списка. Координаты мыши по-прежнему принадлежат строкам.
        let top = if measured.first < drawn.start
            && run.first.display == drawn.start
            && self.extends_before(run.first.display)
        {
            top.min(clip.top() - CAP_HEIGHT)
        } else {
            top
        };
        let bottom = if measured.last >= drawn.end
            && run.last.display + 1 == drawn.end
            && self.extends_after(run.last.display)
        {
            bottom.max(clip.bottom() + CAP_HEIGHT)
        } else {
            bottom
        };
        self.shapes.push(pill(
            Rect::from_min_max(
                eframe::egui::pos2(run.first.row.left() + measured.left, top),
                eframe::egui::pos2(run.first.row.left() + measured.right, bottom),
            ),
            tint(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    use msstudio::editor_engine::EditorBuffer;
    use msstudio_app::workspace::color_preview_value::ListMember;

    fn mark(revision: Revision, line: usize, list_start: u32, right: f32, format: bool) -> Mark {
        let y = line as f32 * 20.25;
        Mark {
            display: line,
            list: super::super::ListKey {
                revision,
                member: ListMember {
                    list_start,
                    list_end: 200,
                    first_item_start: 0,
                    item_start: line as u32 * 10,
                    next_item_start: Some((line as u32 + 1) * 10),
                },
                literal: [2, 4],
                interior: [3, 3],
            },
            row: Rect::from_min_max(pos2(0., y), pos2(300., y + 20.25)),
            edges: (18., right),
            has_preview: format,
        }
    }

    #[test]
    fn list_backdrop_is_one_rectangle_including_plain_and_empty_rows() {
        let revision = EditorBuffer::new_read_only(String::new())
            .unwrap()
            .revision();
        let marks = [
            mark(revision, 0, 7, 180., true),
            mark(revision, 1, 7, 22., false),
            mark(revision, 2, 7, 210., false),
        ];
        let drawn = 0..3;
        let clip = Rect::from_min_max(pos2(0., 0.), pos2(300., 200.));
        let mut layer = Backdrops::default();
        for mark in marks {
            layer.push(mark, &drawn, clip, &mut |_| None);
        }
        let Shape::Vec(shapes) = layer.finish(&drawn, clip, &mut |_| None) else {
            panic!("ожидался слой");
        };
        let [Shape::Rect(rect)] = shapes.as_slice() else {
            panic!("ожидался ровно один прямоугольник");
        };
        assert_eq!(rect.rect.min, pos2(18., 2.));
        assert_eq!(rect.rect.max, pos2(210., marks[2].row.bottom() - 2.));
    }

    #[test]
    fn list_backdrop_through_viewport_keeps_widest_member_and_offscreen_color() {
        let revision = EditorBuffer::new_read_only(String::new())
            .unwrap()
            .revision();
        let marks = [
            mark(revision, 2, 7, 140., false),
            mark(revision, 3, 7, 100., false),
            mark(revision, 4, 8, 205., false),
        ];
        let drawn = 2..4;
        let clip = Rect::from_min_max(pos2(0., 40.5), pos2(300., 81.));
        let mut full = |key: super::super::ListKey| {
            (key.member.list_start == 7).then_some(
                Measure::new(0, (17., 50.), true).merge(Measure::new(9, (18., 250.), false)),
            )
        };
        let mut layer = Backdrops::default();
        for mark in marks {
            layer.push(mark, &drawn, clip, &mut full);
        }
        let Shape::Vec(shapes) = layer.finish(&drawn, clip, &mut full) else {
            panic!("ожидался слой");
        };
        let [Shape::Rect(rect)] = shapes.as_slice() else {
            panic!("другой список без цветов не должен получить фон");
        };
        assert_eq!(rect.rect.left(), 17.);
        assert_eq!(rect.rect.right(), 250.);
        assert!(rect.rect.top() < clip.top());
        assert!(rect.rect.bottom() > clip.bottom());
    }
}

#[cfg(test)]
mod reveal_tests {
    use super::*;
    use eframe::egui::pos2;
    use msstudio::editor_engine::EditorBuffer;
    use msstudio_app::workspace::color_preview_value::ListMember;

    fn member(revision: Revision, display: usize) -> Mark {
        let y = display as f32 * 20.;
        Mark {
            display,
            list: super::super::ListKey {
                revision,
                member: ListMember {
                    list_start: 7,
                    list_end: 200,
                    first_item_start: 0,
                    item_start: display as u32 * 10,
                    next_item_start: Some((display as u32 + 1) * 10),
                },
                literal: [2, 4],
                interior: [3, 3],
            },
            row: Rect::from_min_max(pos2(0., y), pos2(300., y + 20.)),
            edges: (20., 180.),
            has_preview: true,
        }
    }

    #[test]
    fn pending_old_measurements_do_not_replace_a_new_group_extent() {
        let ctx = Context::default();
        let old = EditorBuffer::new_read_only("old".into())
            .unwrap()
            .revision();
        let new = EditorBuffer::new_read_only("new".into())
            .unwrap()
            .revision();
        assert_ne!(old, new);
        let stamp = Stamp {
            owner: Id::unique("pending-list-geometry"),
            revision: old,
            preview_epoch: (1, 1),
            dpi: 1_f32.to_bits(),
            font: 1_f32.to_bits(),
            folds: 0,
        };
        let old_extent = Measure::new(1, (20., 180.), true);
        let new_extent = Measure::new(1, (20., 220.), true);
        let old_result = measured(&ctx, stamp, 7, false, || Some((old_extent, true))).unwrap();
        assert_eq!(old_result.right, 180.);
        let pending = Stamp {
            preview_epoch: (1, 2),
            ..stamp
        };
        let retained = measured(&ctx, pending, 7, true, || {
            panic!("не пересчитывать старую геометрию")
        })
        .unwrap();
        assert_eq!(retained.right, 180.);
        let current = Stamp {
            revision: new,
            ..pending
        };
        assert_eq!(
            measured(&ctx, current, 7, false, || Some((new_extent, true)))
                .unwrap()
                .right,
            220.
        );
        assert!(
            measured(&ctx, pending, 7, true, || panic!(
                "не замещать результат нового снимка"
            ))
            .is_none()
        );
        assert_eq!(
            measured(&ctx, current, 7, false, || panic!(
                "сохранить текущий результат"
            ))
            .unwrap()
            .right,
            220.
        );
    }

    #[test]
    fn revealed_row_splits_only_vertical_backdrop_and_blocks_clip_extension() {
        let revision = EditorBuffer::new_read_only(String::new())
            .unwrap()
            .revision();
        let clip = Rect::from_min_max(pos2(0., 0.), pos2(300., 100.));
        let full = Measure::new(0, (20., 180.), true).merge(Measure::new(4, (20., 180.), true));
        let mut extent = |_| Some(full);
        let mut layer = Backdrops::new([Some(2), None]);
        let drawn = 0..5;
        for display in [0, 1, 3, 4] {
            layer.push(member(revision, display), &drawn, clip, &mut extent);
        }
        let Shape::Vec(shapes) = layer.finish(&drawn, clip, &mut extent) else {
            panic!("ожидались две секции");
        };
        let [Shape::Rect(a), Shape::Rect(b)] = shapes.as_slice() else {
            panic!("редактирование отделяет верхнюю и нижнюю секции");
        };
        assert_eq!((a.rect.left(), a.rect.right()), (20., 180.));
        assert_eq!((b.rect.left(), b.rect.right()), (20., 180.));
        assert!(a.rect.bottom() <= 40. && b.rect.top() >= 60.);
        assert_eq!(a.corner_radius, CornerRadius::same(RADIUS));
        assert_eq!(b.corner_radius, CornerRadius::same(RADIUS));

        let mut clipped = Backdrops::new([Some(2), None]);
        let drawn = 3..5;
        for display in [3, 4] {
            clipped.push(member(revision, display), &drawn, clip, &mut extent);
        }
        let Shape::Vec(shapes) = clipped.finish(&drawn, clip, &mut extent) else {
            panic!("ожидалась секция после раскрытого ряда");
        };
        let [Shape::Rect(remaining)] = shapes.as_slice() else {
            panic!("не расширять подложку за раскрытый ряд");
        };
        assert_eq!(remaining.rect.top(), 62.);
    }
}
