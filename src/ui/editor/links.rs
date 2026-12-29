//! Отображение уже найденных ссылок. Сетевых операций здесь нет;
//! OpenUrl передаётся нативной оболочке только после явного клика.

use std::ops::Range;

use crate::workspace::TextSource;

use eframe::egui::{
    Color32, Context, Event, Galley, Id, OpenUrl, Painter, PointerButton, Pos2, Rect, Stroke, pos2,
    text::{ByteIndex, CCursor, LayoutJob, LayoutSection},
};

/// Добавляет только цвет ссылки, сохраняя шрифт, курсив, эффекты и остальные
/// участки штатной подсветки. Не выделяет память, если ссылок в фрагменте нет.
pub(super) fn overlay(
    mut job: LayoutJob,
    offset: usize,
    links: &[Range<usize>],
    blue: Color32,
) -> LayoutJob {
    let end = offset + job.text.len();
    let first = links.partition_point(|range| range.end <= offset);
    if links.get(first).is_none_or(|range| range.start >= end) {
        return job;
    }
    let old_sections = std::mem::take(&mut job.sections);
    let mut sections = Vec::with_capacity(old_sections.len());
    let mut link_index = first;
    for section in old_sections {
        let start = section.byte_range.start.0;
        let section_end = section.byte_range.end.0;
        if start == section_end {
            sections.push(section);
            continue;
        }
        let mut cursor = start;
        while let Some(link) = links.get(link_index) {
            if link.end <= offset + cursor {
                link_index += 1;
                continue;
            }
            if link.start >= offset + section_end {
                break;
            }
            let left = link.start.max(offset + cursor) - offset;
            let right = link.end.min(offset + section_end) - offset;
            if cursor < left {
                sections.push(piece(&section, cursor..left, None));
            }
            if left < right {
                sections.push(piece(&section, left..right, Some(blue)));
                cursor = right;
            }
            if link.end <= offset + section_end {
                link_index += 1;
            } else {
                break;
            }
        }
        if cursor < section_end {
            sections.push(piece(&section, cursor..section_end, None));
        }
    }
    job.sections = sections;
    job
}

fn piece(section: &LayoutSection, range: Range<usize>, color: Option<Color32>) -> LayoutSection {
    let mut result = section.clone();
    if range.start != section.byte_range.start.0 {
        result.leading_space = 0.;
    }
    result.byte_range = ByteIndex(range.start)..ByteIndex(range.end);
    if let Some(color) = color {
        result.format.color = color;
    }
    result
}

pub(super) struct LinkHit<'a> {
    /// Полный диапазон в документе, даже если отображён лишь его фрагмент.
    pub range: &'a Range<usize>,
    pub rect: Rect,
}

/// Галлея знает настоящие позиции Unicode-глифов. Ближайшая позиция
/// курсора сама по себе недостаточна: курсор может быть за концом URL,
/// над строкой или между двумя ссылками. Проверяем ещё и точный прямоугольник.
pub(super) fn hit<'a>(
    galley: &Galley,
    offset: usize,
    links: &'a [Range<usize>],
    origin: Pos2,
    clip: Rect,
    pointer: Pos2,
) -> Option<LinkHit<'a>> {
    if !clip.contains(pointer) || links.is_empty() || galley.text().is_empty() {
        return None;
    }
    let source = galley.text();
    let cursor = galley.cursor_from_pos(pointer - origin).index.0;
    let byte = source
        .char_indices()
        .nth(cursor)
        .map_or(source.len(), |(i, _)| i)
        + offset;
    let first = links.partition_point(|range| range.end < byte);
    for range in &links[first..] {
        if range.start > byte {
            break;
        }
        if let Some(rect) = visible_rect(galley, offset, range, origin, clip)
            && rect.contains(pointer)
        {
            return Some(LinkHit { range, rect });
        }
    }
    None
}

fn visible_rect(
    galley: &Galley,
    offset: usize,
    range: &Range<usize>,
    origin: Pos2,
    clip: Rect,
) -> Option<Rect> {
    let source = galley.text();
    let start = range.start.max(offset) - offset;
    let end = range.end.min(offset + source.len()).saturating_sub(offset);
    if start >= end || !source.is_char_boundary(start) || !source.is_char_boundary(end) {
        return None;
    }
    let left = galley.pos_from_cursor(CCursor::new(source[..start].chars().count()));
    let right = galley.pos_from_cursor(CCursor::new(source[..end].chars().count()));
    // URL не содержит перевода строки, а редактор не переносит строки.
    if left.top() != right.top() {
        return None;
    }
    let rect = Rect::from_min_max(
        pos2(left.left().min(right.left()), left.top()),
        pos2(left.left().max(right.left()), left.bottom()),
    )
    .translate(origin.to_vec2())
    .intersect(clip);
    (rect.width() > 0. && rect.height() > 0.).then_some(rect)
}

pub(super) fn underline(painter: &Painter, rect: Rect, blue: Color32) {
    let y = rect.bottom() - 2.;
    painter.line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1., blue),
    );
}

/// Одно состояние на редактор, а не на каждую ссылку или открытую вкладку.
#[derive(Clone)]
pub(super) struct PressedLink {
    owner: Id,
    text: TextSource,
    range: Range<usize>,
}

pub(super) struct PrimaryGesture {
    pub press: Option<(Pos2, bool)>,
    pub release: Option<(Pos2, bool)>,
}

pub(super) fn gesture(context: &Context) -> PrimaryGesture {
    let platform = crate::ui::keymap::platform(context);
    context.input(|input| {
        let mut gesture = PrimaryGesture {
            press: None,
            release: None,
        };
        for event in &input.events {
            if let Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            } = event
            {
                let destination = if *pressed {
                    &mut gesture.press
                } else {
                    &mut gesture.release
                };
                *destination = Some((
                    *pos,
                    crate::ui::keymap::navigation_modifier(platform, *modifiers),
                ));
            }
        }
        gesture
    })
}

fn press_id() -> Id {
    Id::unique("editor-comment-link-press")
}

pub(super) fn remember_press(context: &Context, owner: Id, text: TextSource, range: &Range<usize>) {
    context.data_mut(|data| {
        data.insert_temp(
            press_id(),
            PressedLink {
                owner,
                text,
                range: range.clone(),
            },
        )
    });
}

pub(super) fn matching_press(
    context: &Context,
    owner: Id,
    text: &TextSource,
    range: &Range<usize>,
) -> Option<PressedLink> {
    context
        .data_mut(|data| data.get_temp::<PressedLink>(press_id()))
        .filter(|press| {
            // Между нажатием и отпусканием документ не должен измениться.
            press.owner == owner && press.text.same_identity(text) && press.range == *range
        })
}

pub(super) fn clear_press(context: &Context) {
    context.data_mut(|data| data.remove::<PressedLink>(press_id()));
}

pub(in crate::ui) fn retain_press(context: &Context, active: Option<Id>) {
    let can_continue = context.input(|input| {
        input.focused
            && (input.pointer.primary_down()
                || input.pointer.button_released(PointerButton::Primary))
    });
    context.data_mut(|data| {
        if let Some(press) = data.get_temp::<PressedLink>(press_id())
            && (!can_continue || active != Some(press.owner))
        {
            data.remove::<PressedLink>(press_id());
        }
    });
}

pub(super) fn open(context: &Context, source: &str, range: &Range<usize>) -> bool {
    let Some(address) = source
        .get(range.clone())
        .filter(|address| msstudio::links::is_http_link(address))
    else {
        return false;
    };
    context.open_url(OpenUrl::new_tab(address));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{FontId, RawInput, TextFormat, vec2};

    #[test]
    fn overlay_splits_only_link_intersections_and_preserves_format_attributes() {
        let mut job = LayoutJob::default();
        let gray = Color32::GRAY;
        let italic = TextFormat {
            color: gray,
            italics: true,
            font_id: FontId::monospace(13.),
            ..Default::default()
        };
        job.append("# Привет ", 3., italic.clone());
        job.append("https://пример.рф/a", 0., italic.clone());
        job.append(" текст", 0., italic.clone());
        let source = job.text.clone();
        let start = source.find("https://").unwrap();
        let end = source.find(" текст").unwrap();
        let blue = Color32::from_rgb(0x54, 0x8a, 0xf7);
        let colored = overlay(job, 0, std::slice::from_ref(&(start..end)), blue);
        assert_eq!(colored.text, source);
        assert_eq!(colored.sections.first().unwrap().leading_space, 3.);
        for section in colored.sections {
            assert!(section.format.italics);
            let range = section.byte_range.start.0..section.byte_range.end.0;
            assert!(source.get(range.clone()).is_some());
            let expected = if start <= range.start && range.end <= end {
                blue
            } else {
                gray
            };
            assert_eq!(section.format.color, expected);
        }
    }

    #[test]
    fn actual_galley_hit_excludes_outside_and_supports_unicode_clipping() {
        let source = "# 🚀 https://пример.рф/a trailing";
        let start = source.find("https://").unwrap();
        let end = source.find(" trailing").unwrap();
        let span = start..end;
        let spans = std::slice::from_ref(&span);
        let context = Context::default();
        context
            .run_headless_ui(RawInput::default(), |ui| {
                let origin = pos2(20., 10.);
                let clip = Rect::from_min_size(origin, vec2(600., 100.));
                let fragment_start = source.find("пример").unwrap();
                let fragment = &source[fragment_start..];
                let galley = ui.painter().layout_no_wrap(
                    fragment.into(),
                    FontId::monospace(13.),
                    Color32::WHITE,
                );
                let rect = visible_rect(&galley, fragment_start, &spans[0], origin, clip).unwrap();
                let found =
                    hit(&galley, fragment_start, spans, origin, clip, rect.center()).unwrap();
                assert_eq!(found.range, &spans[0]);
                assert!(
                    hit(
                        &galley,
                        fragment_start,
                        spans,
                        origin,
                        clip,
                        rect.right_center() + vec2(4., 0.)
                    )
                    .is_none()
                );
                assert!(
                    hit(
                        &galley,
                        fragment_start,
                        spans,
                        origin,
                        clip,
                        rect.center() + vec2(0., 25.)
                    )
                    .is_none()
                );
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn open_url_output_contains_only_a_valid_explicit_link() {
        let context = Context::default();
        let address = "https://example.test/путь?q=1#fragment";
        let output = context.run_headless_ui(RawInput::default(), |ui| {
            assert!(open(ui.ctx(), address, &(0..address.len())));
            let unsafe_url = "file:///tmp/test";
            assert!(!open(ui.ctx(), unsafe_url, &(0..unsafe_url.len())));
        });
        let commands = output.platform_output.commands;
        assert_eq!(
            commands
                .iter()
                .filter(|command| matches!(command, eframe::egui::OutputCommand::OpenUrl(_)))
                .count(),
            1
        );
        assert!(
            commands.contains(&eframe::egui::OutputCommand::OpenUrl(OpenUrl::new_tab(
                address
            )))
        );
    }
}
