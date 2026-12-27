//! Выбор слова/строки по уже отрисованному UTF-8 документу.
//! Состояние ограничено одной активной вкладкой; содержимое не копируется.

use std::ops::Range;

use eframe::egui::{Pos2, Rect};
use msstudio::editor_engine::{Revision, Selection};

use crate::{
    presentation::EditorInput,
    workspace::{PreviewText, word_char},
};

use super::super::viewport::VisualLine;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PointerKind {
    Press,
    Move,
    Release,
    Hover,
}

pub(super) struct PointerHit {
    pub pos: Pos2,
    pub target_pos: Pos2,
    pub kind: PointerKind,
    pub target: Option<Hit>,
    pub selected_text: bool,
    pub task: bool,
    pub drop_target: Option<super::text_drag::Target>,
    pub link: Option<Range<usize>>,
}

impl PointerHit {
    /// Целевая каретка требует действительной строки и реальной точки
    /// внутри viewport, без подстановки ограниченной координаты мыши.
    pub fn record_drop(
        &mut self,
        target: &Hit,
        visual: &VisualLine,
        origin: Pos2,
        row: Rect,
        area: Rect,
    ) {
        if matches!(self.kind, PointerKind::Release | PointerKind::Hover)
            && area.contains(self.pos)
            && let Some(local) = visual.local_rect(target.byte)
        {
            let x = origin.x + local.left();
            self.drop_target = Some(super::text_drag::Target {
                byte: target.byte,
                caret: if visual.is_markdown() {
                    Rect::from_min_max(origin + local.min.to_vec2(), origin + local.max.to_vec2())
                } else {
                    row.with_min_x(x).with_max_x(x)
                },
            });
        }
    }
}

#[derive(Clone)]
pub(super) struct Hit {
    pub byte: usize,
    word: Range<usize>,
    line: Range<usize>,
    gutter: bool,
}

impl Hit {
    pub(super) fn from_visual(
        document: &PreviewText,
        visual: &VisualLine,
        origin: Pos2,
        row: Rect,
        position: Pos2,
        index: usize,
        gutter: bool,
    ) -> Self {
        if gutter {
            let line = whole_line(document, index);
            let last = visual.last_source_row(index);
            let line = line.start..whole_line(document, last).end;
            return Self {
                byte: line.start,
                word: line.start..line.start,
                line,
                gutter,
            };
        }
        let raw_byte = visual.hit(position, origin).0;
        let index = if visual.fold_map().is_some() {
            document.line_index(raw_byte)
        } else {
            index
        };
        let line = whole_line(document, index);
        let logical = document.line_range(index);
        let fragment = visual.range();
        let byte = nearest_grapheme(document, visual, origin, position, index, raw_byte);
        let symbol =
            if !row.contains(position) || position.y >= row.bottom() || position.x < origin.x {
                None
            } else if visual.is_mapped() {
                visual.glyph_byte(position, origin)
            } else if position.x < origin.x + visual.galley.size().x {
                // Реальная ячейка под мышью, а не только ближайшая вставочная
                // позиция: правая половина минуса/цифры остаётся частью числа.
                let cursor_x = visual.local_x(raw_byte).map_or(0., |x| origin.x + x);
                if position.x < cursor_x && raw_byte > fragment.start {
                    document.text[..raw_byte]
                        .char_indices()
                        .next_back()
                        .map(|(at, _)| at)
                } else {
                    (raw_byte < fragment.end).then_some(raw_byte)
                }
            } else if fragment.end == logical.end {
                // За последним глифом слово выбирается с конца настоящей
                // строки. Каретка одного клика остаётся в физическом конце.
                last_nonblank(document, logical.clone()).filter(|at| fragment.contains(at))
            } else {
                None
            };
        let word = symbol.map_or(byte..byte, |at| {
            token_at(document, at, document.line_range(document.line_index(at)))
        });
        Self {
            byte,
            word,
            line,
            gutter,
        }
    }

    pub(super) fn from_projected(document: &PreviewText, byte: usize, gutter: bool) -> Self {
        let index = document.line_index(byte);
        let logical = document.line_range(index);
        let line = whole_line(document, index);
        let byte = if gutter {
            logical.start
        } else {
            grapheme_bounds(document, byte.min(logical.end), logical.clone()).start
        };
        Self {
            byte,
            word: if gutter {
                byte..byte
            } else {
                word_at(document, byte, logical)
            },
            line,
            gutter,
        }
    }

    pub(super) fn timed_at(document: &PreviewText, byte: usize) -> Self {
        let index = document.line_index(byte);
        let logical = document.line_range(index);
        let at = byte.min(logical.end);
        let symbol = (at < logical.end)
            .then_some(at)
            .or_else(|| last_nonblank(document, logical.clone()));
        Self {
            byte: at,
            word: symbol.map_or(at..at, |symbol| token_at(document, symbol, logical)),
            line: whole_line(document, index),
            gutter: false,
        }
    }

    /// Нажатие на пустой хвост viewport не относится к последнему
    /// глифу/строке. Даже при повторном клике исходная точка — EOF.
    pub(super) fn eof(document: &PreviewText) -> Self {
        let byte = document.text.len();
        Self {
            byte,
            word: byte..byte,
            line: byte..byte,
            gutter: false,
        }
    }

    pub(super) fn boundary(document: &PreviewText, index: usize, end: bool) -> Self {
        let line = whole_line(document, index);
        let byte = if end { line.end } else { line.start };
        Self {
            byte,
            word: byte..byte,
            line,
            gutter: false,
        }
    }

    #[cfg(test)]
    pub(super) fn test_at(byte: usize) -> Self {
        Self {
            byte,
            word: byte..byte,
            line: byte..byte,
            gutter: false,
        }
    }
}

fn whole_line(document: &PreviewText, index: usize) -> Range<usize> {
    let line = document.line_range(index);
    line.start..if index + 1 < document.line_count() {
        document.line_range(index + 1).start
    } else {
        line.end
    }
}

fn last_nonblank(document: &PreviewText, line: Range<usize>) -> Option<usize> {
    let (offset, _) = document.text[line.clone()]
        .char_indices()
        .rev()
        .find(|(_, ch)| !ch.is_whitespace())?;
    Some(grapheme_bounds(document, line.start + offset, line).start)
}

fn token_at(document: &PreviewText, at: usize, line: Range<usize>) -> Range<usize> {
    if let Some(number) = document
        .analysis()
        .and_then(|analysis| analysis.number_at(at))
        && number.start >= line.start
        && number.end <= line.end
        && let Some(literal) = document.text.get(number.clone())
    {
        let end = number.start + literal.trim_end_matches([' ', '\t', '\x0c']).len();
        if (number.start..end).contains(&at) {
            return number.start..end;
        }
    }
    word_at(document, at, line)
}

fn word_at(document: &PreviewText, at: usize, line: Range<usize>) -> Range<usize> {
    let source = &document.text;
    let Some(symbol) = source
        .get(at..line.end)
        .and_then(|suffix| suffix.chars().next())
    else {
        return at..at;
    };
    let class = |ch| {
        if word_char(ch) {
            0
        } else if char::is_whitespace(ch) {
            1
        } else {
            2
        }
    };
    let kind = class(symbol);
    let same = |ch| class(ch) == kind;
    let preceding: usize = source[line.start..at]
        .chars()
        .rev()
        .take_while(|&ch| same(ch))
        .map(char::len_utf8)
        .sum();
    let following: usize = source[at..line.end]
        .chars()
        .take_while(|&ch| same(ch))
        .map(char::len_utf8)
        .sum();
    let start = grapheme_bounds(document, at - preceding, line.clone()).start;
    let end = grapheme_bounds(document, at + following, line).end;
    start..end
}

pub(super) fn nearest_grapheme(
    document: &PreviewText,
    visual: &VisualLine,
    origin: Pos2,
    position: Pos2,
    index: usize,
    byte: usize,
) -> usize {
    let edges = grapheme_bounds(document, byte, document.line_range(index));
    if edges.is_empty() {
        return byte;
    }
    let distance = |at| {
        visual.local_rect(at).map_or(f32::INFINITY, |rect| {
            if visual.is_markdown() {
                (position - (origin + rect.center().to_vec2())).length()
            } else {
                (position.x - (origin.x + rect.left())).abs()
            }
        })
    };
    if distance(edges.start) <= distance(edges.end) {
        edges.start
    } else {
        edges.end
    }
}

fn grapheme_bounds(document: &PreviewText, at: usize, line: Range<usize>) -> Range<usize> {
    use unicode_segmentation::GraphemeCursor;
    let text = &document.text[line.clone()];
    let offset = at - line.start;
    let cursor = || GraphemeCursor::new(offset, text.len(), true);
    if cursor().is_boundary(text, 0).unwrap_or(true) {
        return at..at;
    }
    let before = cursor()
        .prev_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(offset);
    let after = cursor()
        .next_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(offset);
    line.start + before..line.start + after
}

#[derive(Clone)]
struct Click {
    at: Pos2,
    time: f64,
    count: u8,
}

#[derive(Clone)]
enum Granularity {
    Caret,
    Word(Range<usize>),
    Line(Range<usize>),
}

#[derive(Clone)]
struct Drag {
    at: Pos2,
    time: f64,
    count: u8,
    granularity: Granularity,
    // Выбор в момент нажатия фиксирует геометрию цветной проекции до release.
    preview_selection: Option<Selection>,
    moved: bool,
    lead: usize,
    viewport: Option<Rect>,
    timer: crate::ui::selection_scroll::Timer,
    // Preserve the last timed lead on release outside, also after
    // reaching BOF/EOF and stopping the actual timer.
    timed: [i32; 2],
}

#[derive(Clone, Default)]
pub(super) struct Gesture {
    revision: Option<Revision>,
    drag: Option<Drag>,
    completed: Option<Click>,
}

impl Gesture {
    pub fn reconcile(&mut self, revision: Revision) {
        if self.revision != Some(revision) {
            *self = Self {
                revision: Some(revision),
                ..Self::default()
            };
        }
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn cancel(&mut self) {
        self.drag = None;
        self.completed = None;
    }

    pub fn repeated(&self, at: Pos2, time: f64, (delay, distance): (f64, f32)) -> bool {
        self.completed.as_ref().is_some_and(|previous| {
            time >= previous.time
                && time - previous.time <= delay
                && previous.at.distance(at) <= distance
        })
    }

    pub fn press(
        &mut self,
        hit: &Hit,
        at: Pos2,
        time: f64,
        (delay, distance): (f64, f32),
        shift: bool,
        count_click: bool,
    ) -> EditorInput {
        let count = if count_click && !hit.gutter {
            self.completed
                .as_ref()
                .filter(|_| self.repeated(at, time, (delay, distance)))
                .map_or(1, |prev| prev.count % 3 + 1)
        } else {
            1
        };
        let granularity = if hit.gutter || count == 3 {
            Granularity::Line(hit.line.clone())
        } else if count == 2 {
            Granularity::Word(hit.word.clone())
        } else {
            Granularity::Caret
        };
        let command = match &granularity {
            Granularity::Line(range) | Granularity::Word(range) => {
                selection(range.start, range.end)
            }
            Granularity::Caret => EditorInput::SetCaret {
                byte: hit.byte,
                extend: shift,
            },
        };
        self.drag = Some(Drag {
            at,
            time,
            count: if count_click && !hit.gutter { count } else { 0 },
            granularity,
            preview_selection: None,
            moved: false,
            lead: command_lead(&command),
            viewport: None,
            timer: Default::default(),
            timed: [0; 2],
        });
        self.completed = None;
        command
    }

    pub fn set_preview_selection(&mut self, selection: Option<Selection>) {
        if let Some(drag) = &mut self.drag {
            drag.preview_selection = selection;
        }
    }

    pub fn preview_selection(&self) -> Option<Selection> {
        self.drag.as_ref().and_then(|drag| drag.preview_selection)
    }

    pub fn move_to(&mut self, hit: &Hit, at: Pos2, distance: f32) -> Option<EditorInput> {
        let drag = self.drag.as_mut()?;
        if !drag.moved && drag.at.distance(at) <= distance {
            return None;
        }
        drag.moved = true;
        let command = match &drag.granularity {
            Granularity::Caret => EditorInput::SetCaret {
                byte: hit.byte,
                extend: true,
            },
            Granularity::Word(anchor) => extend(anchor, &hit.word),
            Granularity::Line(anchor) => extend(anchor, &hit.line),
        };
        drag.lead = command_lead(&command);
        Some(command)
    }

    pub fn move_timed(
        &mut self,
        hit: &Hit,
        at: Pos2,
        distance: f32,
        direction: i32,
    ) -> Option<EditorInput> {
        let drag = self.drag.as_mut()?;
        // IDEA special selection snaps the actual caret to the directed
        // word/line boundary. Crossing the original range reverses its
        // direction so a later tick advances outside it, not inside it.
        let range = match &drag.granularity {
            Granularity::Word(anchor)
                if hit.word.start >= anchor.start && hit.word.end <= anchor.end =>
            {
                Some(anchor)
            }
            Granularity::Line(anchor)
                if hit.line.start >= anchor.start && hit.line.end <= anchor.end =>
            {
                Some(anchor)
            }
            _ => None,
        };
        if let Some(anchor) = range {
            let command = if direction < 0 {
                selection(anchor.end, anchor.start)
            } else {
                selection(anchor.start, anchor.end)
            };
            drag.lead = command_lead(&command);
            drag.moved = true;
            return Some(command);
        }
        self.move_to(hit, at, distance)
    }

    pub fn lead(&self) -> Option<usize> {
        self.drag.as_ref().map(|drag| drag.lead)
    }

    pub fn set_viewport(&mut self, viewport: Rect) {
        if let Some(drag) = &mut self.drag {
            if drag.viewport.is_some_and(|old| old != viewport) {
                self.cancel();
            } else {
                drag.viewport = Some(viewport);
            }
        }
    }

    /// The actual pointer has left the visible text. Do not clamp it
    /// into a different caret; continue from the previous lead by timer.
    pub fn scroll_moved(
        &mut self,
        pos: Pos2,
        rect: Rect,
        offset: eframe::egui::Vec2,
        maximum: eframe::egui::Vec2,
        now: f64,
    ) -> bool {
        let Some(drag) = &mut self.drag else {
            return false;
        };
        let raw = crate::ui::selection_scroll::overflow(pos, rect);
        let mut distances = raw;
        if matches!(drag.granularity, Granularity::Line(_)) {
            distances[0] = 0;
        }
        for (axis, distance) in distances.iter_mut().enumerate() {
            let sign = distance.signum();
            if raw[axis].signum() != drag.timed[axis] {
                drag.timed[axis] = 0;
            }
            // While already scrolling this axis, reaching the viewport
            // limit can still leave real rows/columns ahead of the lead.
            if drag.timer.direction(axis) != sign
                && (sign < 0 && offset[axis] <= 0.
                    || sign > 0 && offset[axis] >= maximum[axis] - 0.5)
            {
                *distance = 0;
            }
            if *distance != 0 {
                drag.timed[axis] = distance.signum();
            }
        }
        drag.timer.update(distances[0], distances[1], now);
        let outside = drag.timed.iter().any(|&axis| axis != 0);
        drag.moved |= outside;
        outside
    }

    pub fn preserve_timed_release(&self, pos: Pos2, rect: Rect) -> bool {
        let raw = crate::ui::selection_scroll::overflow(pos, rect);
        self.drag.as_ref().is_some_and(|drag| {
            drag.timed
                .iter()
                .zip(raw)
                .any(|(&sign, d)| sign != 0 && sign == d.signum())
        })
    }

    pub fn timer_active(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.timer.active())
    }

    pub fn timer_direction(&self, axis: usize) -> i32 {
        self.drag
            .as_ref()
            .map_or(0, |drag| drag.timer.direction(axis))
    }

    pub fn stop_scroll_axis(&mut self, axis: usize) {
        if let Some(drag) = &mut self.drag {
            drag.timer.stop_axis(axis);
        }
    }

    pub fn tick(&mut self, now: f64, allow_step: bool) -> crate::ui::selection_scroll::Step {
        self.drag
            .as_mut()
            .map_or_else(Default::default, |drag| drag.timer.tick(now, allow_step))
    }

    pub fn has_drag_movement(&self, at: Pos2, distance: f32) -> bool {
        self.drag
            .as_ref()
            .is_some_and(|drag| drag.moved || drag.at.distance(at) > distance)
    }

    pub fn release(&mut self, position: Pos2, time: f64, distance: f32) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        if !drag.moved
            && drag.count != 0
            && drag.at.distance(position) <= distance
            && time >= drag.time
        {
            self.completed = Some(Click {
                at: position,
                time,
                count: drag.count,
            });
        }
        true
    }
}

fn command_lead(command: &EditorInput) -> usize {
    match *command {
        EditorInput::SetCaret { byte, .. } => byte,
        EditorInput::SetSelection { head, .. } => head,
        _ => unreachable!("gesture emits selection commands only"),
    }
}

fn selection(anchor: usize, head: usize) -> EditorInput {
    EditorInput::SetSelection { anchor, head }
}

fn extend(anchor: &Range<usize>, current: &Range<usize>) -> EditorInput {
    if current.start < anchor.start {
        selection(anchor.end, current.start)
    } else if current.end > anchor.end {
        selection(anchor.start, current.end)
    } else {
        selection(anchor.start, anchor.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
    use eframe::egui::{Context, RawInput, ViewportId, pos2, vec2};
    use std::path::Path;

    #[test]
    fn jitter_after_press_does_not_extend_but_real_drag_does() {
        let mut gesture = Gesture::default();
        let at = pos2(100., 110.);
        let jitter = pos2(102., 111.);
        let moved = pos2(110., 110.);
        // Повторная раскладка может вернуть другой байт даже под той же точкой.
        gesture.press(&Hit::test_at(7), at, 1., (0.5, 6.), false, true);
        assert!(gesture.move_to(&Hit::test_at(1), jitter, 6.).is_none());
        assert_eq!(gesture.lead(), Some(7));
        assert!(!gesture.has_drag_movement(jitter, 6.));
        assert!(gesture.release(jitter, 1.1, 6.));
        assert!(!gesture.dragging());
        assert!(gesture.move_to(&Hit::test_at(2), moved, 6.).is_none());

        gesture.press(&Hit::test_at(7), at, 2., (0.5, 6.), false, true);
        assert!(matches!(
            gesture.move_to(&Hit::test_at(9), moved, 6.),
            Some(EditorInput::SetCaret {
                byte: 9,
                extend: true
            })
        ));
        // После настоящего drag возвращение мыши к исходной точке тоже выделяет.
        assert!(matches!(
            gesture.move_to(&Hit::test_at(7), at, 6.),
            Some(EditorInput::SetCaret {
                byte: 7,
                extend: true
            })
        ));
        assert!(gesture.release(at, 2.1, 6.));
    }

    #[test]
    fn captured_timer_preserves_lead_and_release_at_edge() {
        let mut gesture = Gesture::default();
        let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
        let start = pos2(100., 110.);
        let outside = pos2(100., 370.);
        gesture.press(&Hit::test_at(7), start, 1., (0.5, 6.), false, true);
        gesture.set_viewport(rect);
        assert!(gesture.scroll_moved(outside, rect, vec2(0., 0.), vec2(500., 2000.), 1.));
        assert_eq!(gesture.lead(), Some(7));
        assert_eq!(gesture.tick(1.05, true).y, 0);
        assert_eq!(gesture.tick(1.101, true).y, 3);
        assert!(gesture.preserve_timed_release(outside, rect));
        gesture.stop_scroll_axis(1);
        assert!(!gesture.timer_active());
        assert!(gesture.preserve_timed_release(outside, rect));
        assert!(gesture.release(outside, 1.2, 6.));
        assert!(gesture.tick(2., true).repaint.is_none());

        gesture.press(&Hit::test_at(7), start, 2., (0.5, 6.), false, true);
        gesture.set_viewport(rect);
        assert!(gesture.scroll_moved(outside, rect, vec2(0., 0.), vec2(500., 2000.), 2.));
        assert!(!gesture.scroll_moved(start, rect, vec2(0., 0.), vec2(500., 2000.), 2.01));
        assert!(!gesture.preserve_timed_release(start, rect));
        assert!(gesture.tick(5., true).repaint.is_none());
        gesture.set_viewport(rect.translate(vec2(1., 0.)));
        assert!(!gesture.dragging());
    }

    #[test]
    fn word_and_line_timer_lead_is_the_snapped_caret() {
        let mut gesture = Gesture::default();
        let pos = pos2(100., 110.);
        let hit = Hit {
            byte: 3,
            word: 0..10,
            line: 0..20,
            gutter: false,
        };
        gesture.press(&hit, pos, 1., (0.5, 6.), false, true);
        gesture.release(pos, 1.01, 6.);
        gesture.press(&hit, pos, 1.1, (0.5, 6.), false, true);
        assert_eq!(gesture.lead(), Some(10));
        assert!(matches!(
            gesture.move_timed(&hit, pos, 6., -1),
            Some(EditorInput::SetSelection {
                anchor: 10,
                head: 0
            })
        ));
        assert_eq!(gesture.lead(), Some(0));
        gesture.cancel();
        let gutter = Hit {
            gutter: true,
            ..hit
        };
        gesture.press(&gutter, pos, 2., (0.5, 6.), false, true);
        assert_eq!(gesture.lead(), Some(20));
        assert!(matches!(
            gesture.move_timed(&gutter, pos, 6., -1),
            Some(EditorInput::SetSelection {
                anchor: 20,
                head: 0
            })
        ));
        assert_eq!(gesture.lead(), Some(0));
    }

    #[test]
    fn blank_tail_is_canonical_eof_even_without_final_newline_or_with_unicode() {
        for source in ["", "tail", "ключ: 🚀е\u{301}", "first\nlast\n", "line\n\n"] {
            let document = PreviewText::for_path(source.into(), Path::new("a.yml"));
            let hit = Hit::eof(&document);
            assert_eq!(hit.byte, source.len());
            assert_eq!(hit.word, source.len()..source.len());
            assert_eq!(hit.line, source.len()..source.len());
            let mut gesture = Gesture::default();
            let from = pos2(70., 220.);
            assert!(matches!(
                gesture.press(&hit, from, 1., (0.3, 5.), false, true),
                EditorInput::SetCaret { byte, extend: false } if byte == source.len()
            ));
            assert!(matches!(
                gesture.move_to(&Hit::boundary(&document, 0, false), pos2(70., 40.), 5.),
                Some(EditorInput::SetCaret {
                    byte: 0,
                    extend: true
                })
            ));
        }
    }

    #[test]
    fn numeric_sign_and_digits_share_actual_number_cell_across_formats_at_fractional_scale() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.25);
        ctx.run_headless_ui(input, |ui| {
            for (file, source) in [
                ("a.yml", "cooldown: -12\n"),
                ("a.toml", "cooldown = -12\n"),
                ("a.properties", "cooldown=-12  \n"),
                ("a.json", "{\"cooldown\": -12}\n"),
                ("a.conf", "cooldown = -12\n"),
            ] {
                let document = PreviewText::for_path(source.into(), Path::new(file));
                let visual = VisualLine::layout(
                    ui.painter(),
                    &document,
                    0,
                    None,
                    &ISLAND_DARK.editor,
                    false,
                );
                let row = Rect::from_min_size(pos2(19.2, 50.4), vec2(320., 22.));
                let origin = visual.origin(row, 8.);
                let start = source.find("-12").unwrap();
                for at in start..start + 3 {
                    let x = (visual.local_x(at).unwrap() + visual.local_x(at + 1).unwrap()) * 0.5;
                    let hit = Hit::from_visual(
                        &document,
                        &visual,
                        origin,
                        row,
                        pos2(origin.x + x, row.center().y),
                        0,
                        false,
                    );
                    assert_eq!(&source[hit.word], "-12", "{file} at {at}");
                }
                let gutter =
                    Hit::from_visual(&document, &visual, origin, row, row.left_center(), 0, true);
                assert_eq!(gutter.line, 0..source.len());
            }
            let source = "cooldown: \"-12\"";
            let document = PreviewText::for_path(source.into(), Path::new("a.yml"));
            let visual =
                VisualLine::layout(ui.painter(), &document, 0, None, &ISLAND_DARK.editor, false);
            let row = Rect::from_min_size(pos2(0., 0.), vec2(320., 22.));
            let origin = visual.origin(row, 8.);
            let start = source.find("-12").unwrap() + 1;
            let x = (visual.local_x(start).unwrap() + visual.local_x(start + 1).unwrap()) * 0.5;
            let hit = Hit::from_visual(
                &document,
                &visual,
                origin,
                row,
                pos2(origin.x + x, row.center().y),
                0,
                false,
            );
            assert_eq!(&source[hit.word], "12");
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn number_boundaries_and_stale_highlights_match_plain_hit_testing() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let word_at = |document: &PreviewText, at: usize, fraction: f32| {
                let index = document.line_index(at);
                let visual = VisualLine::layout(
                    ui.painter(),
                    document,
                    index,
                    None,
                    &ISLAND_DARK.editor,
                    false,
                );
                let row = Rect::from_min_size(pos2(19., 50.), vec2(320., 22.));
                let origin = visual.origin(row, 8.);
                let next = at + document.text[at..].chars().next().unwrap().len_utf8();
                let left = visual.local_x(at).unwrap();
                let right = visual.local_x(next).unwrap();
                Hit::from_visual(
                    document,
                    &visual,
                    origin,
                    row,
                    pos2(origin.x + left + (right - left) * fraction, row.center().y),
                    index,
                    false,
                )
                .word
            };
            for (file, source, glyph) in [
                ("test.yml", "s: \"-1\"\n", "1"),
                ("test.yml", "-1: value\n", "1"),
                ("test.yml", "# -1\n", "1"),
                ("test.yml", "tag: plugin-1\n", "1"),
                ("test.json", "[-1,-2]", ","),
                ("test.properties", "n=-1   \n", "   "),
            ] {
                let analyzed = PreviewText::for_path(source.into(), Path::new(file));
                let plain = PreviewText::for_path(source.into(), Path::new("test.txt"));
                let at = source.find(glyph).unwrap();
                for fraction in [0.2, 0.8] {
                    assert_eq!(
                        word_at(&analyzed, at, fraction),
                        word_at(&plain, at, fraction),
                        "{file}: {source} ({fraction})"
                    );
                }
            }

            let source = "# новая строка\nn: -1\n";
            let stale = PreviewText::for_path("n: -1\n".into(), Path::new("test.yml"))
                .projected_for_test(source.into());
            assert!(stale.highlight_analysis().is_some());
            assert!(stale.analysis().is_none());
            let plain = PreviewText::for_path(source.into(), Path::new("test.txt"));
            let at = source.find('1').unwrap();
            for fraction in [0.2, 0.8] {
                assert_eq!(word_at(&stale, at, fraction), word_at(&plain, at, fraction));
            }
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn double_click_after_line_selects_last_token_without_moving_single_click() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        ctx.run_headless_ui(RawInput::default(), |ui| {
            for (file, source, index, expected) in [
                ("a.yml", "n: -1\r\nnext: word\r\n", 0, "-1"),
                ("a.toml", "n = -12.5e-2", 0, "-12.5e-2"),
                ("a.properties", "n=-1  \t\n", 0, "-1"),
                ("a.json", "[\n  -1\n]\n", 1, "-1"),
                ("a.conf", "n = -1\n", 0, "-1"),
                ("a.json", "[-1]", 0, "]"),
                ("a.yml", "value: \"-1\"\n", 0, "\""),
                ("a.yml", "# number -1\n", 0, "1"),
                ("a.txt", "доброе кафе\u{301}  ", 0, "кафе\u{301}"),
                ("a.txt", "person 👩‍💻", 0, "👩‍💻"),
                ("a.txt", "text\n\nnext", 1, ""),
                ("a.txt", "text\n  \t\nnext", 1, ""),
            ] {
                let document = PreviewText::for_path(source.into(), Path::new(file));
                let visual = VisualLine::layout(
                    ui.painter(),
                    &document,
                    index,
                    None,
                    &ISLAND_DARK.editor,
                    false,
                );
                let row = Rect::from_min_size(pos2(40., 50.), vec2(420., 22.));
                let origin = visual.origin(row, 8.) - vec2(16., 0.);
                // Начало текста сдвинуто влево как при горизонтальной прокрутке.
                let at = pos2(origin.x + visual.galley.size().x + 24., row.center().y);
                let hit = Hit::from_visual(&document, &visual, origin, row, at, index, false);
                let mut gesture = Gesture::default();
                let timings = (0.5, 6.);
                assert!(
                    matches!(gesture.press(&hit, at, 0.0, timings, false, true),
                        EditorInput::SetCaret { byte, .. } if byte == document.line_range(index).end),
                    "{file}: {source:?}"
                );
                assert!(gesture.release(at, 0.02, 6.));
                let EditorInput::SetSelection { anchor, head } =
                    gesture.press(&hit, at, 0.1, timings, false, true)
                else {
                    panic!("double click must select {file}: {source:?}");
                };
                assert_eq!(&source[anchor..head], expected, "{file}: {source:?}");
                assert!(gesture.release(at, 0.12, 6.));
                assert!(
                    matches!(gesture.press(&hit, at, 0.2, timings, false, true),
                        EditorInput::SetSelection { anchor, head } if (anchor..head) == whole_line(&document, index)),
                    "{file}: {source:?}"
                );
            }
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn line_end_selection_requires_the_real_end_and_current_syntax() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let stale = PreviewText::for_path("n: -1\n".into(), Path::new("a.yml"))
                .projected_for_test("n: -2\n".into());
            assert!(stale.analysis().is_none());
            let hit_at = |document: &PreviewText, x: f32, y: f32| {
                let visual =
                    VisualLine::layout(ui.painter(), document, 0, None, &ISLAND_DARK.editor, false);
                let row = Rect::from_min_size(pos2(12., 50.), vec2(100_000., 22.));
                let origin = visual.origin(row, 8.);
                Hit::from_visual(document, &visual, origin, row, pos2(x, y), 0, false).word
            };
            assert_eq!(&stale.text[hit_at(&stale, 300., 60.)], "2");
            assert!(hit_at(&stale, 13., 60.).is_empty(), "left inset");
            assert!(hit_at(&stale, 300., 73.).is_empty(), "outside row");

            let clipped = PreviewText::for_path("word ".repeat(1_800), Path::new("a.txt"));
            assert!(hit_at(&clipped, 99_999., 60.).is_empty(), "clipped preview");
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn double_then_triple_selects_and_drags_whole_line_without_inverting_range() {
        let mut gesture = Gesture::default();
        let first = Hit {
            byte: 7,
            word: 6..9,
            line: 4..12,
            gutter: false,
        };
        let previous = Hit {
            byte: 2,
            word: 2..3,
            line: 0..4,
            gutter: false,
        };
        let next = Hit {
            byte: 13,
            word: 13..14,
            line: 12..17,
            gutter: false,
        };
        let at = pos2(20., 50.);
        let timings = (0.5, 6.);
        assert!(matches!(
            gesture.press(&first, at, 0.0, timings, false, true),
            EditorInput::SetCaret { byte: 7, .. }
        ));
        assert!(gesture.release(at, 0.02, 6.));
        assert!(matches!(
            gesture.press(&first, at, 0.1, timings, false, true),
            EditorInput::SetSelection { anchor: 6, head: 9 }
        ));
        assert!(gesture.release(at, 0.12, 6.));
        assert!(matches!(
            gesture.press(&first, at, 0.2, timings, false, true),
            EditorInput::SetSelection {
                anchor: 4,
                head: 12
            }
        ));
        assert!(matches!(
            gesture.move_to(&previous, pos2(20., 25.), 6.),
            Some(EditorInput::SetSelection {
                anchor: 12,
                head: 0
            })
        ));
        assert!(matches!(
            gesture.move_to(&next, pos2(20., 80.), 6.),
            Some(EditorInput::SetSelection {
                anchor: 4,
                head: 17
            })
        ));
        assert!(gesture.has_drag_movement(pos2(20., 80.), 6.));
        assert!(gesture.release(pos2(20., 80.), 0.4, 6.));
        assert!(matches!(
            gesture.press(&first, at, 0.45, timings, false, true),
            EditorInput::SetCaret { byte: 7, .. }
        ));
        gesture.cancel();
        let gutter = Hit {
            gutter: true,
            ..first
        };
        assert!(matches!(
            gesture.press(&gutter, at, 0.6, timings, false, false),
            EditorInput::SetSelection {
                anchor: 4,
                head: 12
            }
        ));
    }

    #[test]
    fn ordinary_word_range_does_not_cut_a_zwj_or_combining_grapheme() {
        let source = "a 👩‍💻 е\u{301} x";
        let document = PreviewText::for_path(source.into(), Path::new("a.txt"));
        let start = source.find('👩').unwrap();
        let zwj = source.find('\u{200d}').unwrap();
        let end = source.find('💻').unwrap() + '💻'.len_utf8();
        let line = document.line_range(0);
        let range = word_at(&document, zwj, line.clone());
        assert_eq!(range, start..end);
        let combining = source.find('\u{301}').unwrap();
        let range = word_at(&document, combining, line);
        assert_eq!(&source[range], "е\u{301}");
    }
}
