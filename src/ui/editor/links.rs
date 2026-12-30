//! Отображение уже найденных ссылок. Сетевых операций здесь нет;
//! OpenUrl передаётся нативной оболочке только после явного клика.

use std::ops::Range;

use crate::{
    theme::EditorPalette,
    workspace::{PreviewText, SyntaxFormat, TextSource},
};

use super::{color, viewport::VisualLine};

use eframe::egui::{
    Color32, Context, Event, Galley, Id, OpenUrl, Painter, PointerButton, Pos2, Rect, Stroke, pos2,
    text::CCursor,
};

/// Только пересечения с видимым исходным фрагментом.
pub(super) fn intersections(
    links: &[Range<usize>],
    visible: Range<usize>,
) -> impl Iterator<Item = &Range<usize>> {
    let first = links.partition_point(|range| range.end <= visible.start);
    links[first..]
        .iter()
        .take_while(move |range| range.start < visible.end)
}

/// В покое глифы сохраняют цвет и начертание комментария. Линия и
/// активный цвет не участвуют в раскладке и не меняют hit-test.
pub(super) fn paint_underlines(
    painter: &Painter,
    visual: &VisualLine,
    origin: Pos2,
    document: &PreviewText,
    active: Option<&Range<usize>>,
    palette: &EditorPalette,
) {
    let links = document.links();
    let idle = document.syntax_format() != Some(SyntaxFormat::Json);
    if links.is_empty() || visual.is_markdown() || !idle && active.is_none() {
        return;
    }
    let paint = |range: &Range<usize>, rect: Rect| {
        let focused = active == Some(range);
        if (focused || idle) && rect.intersects(painter.clip_rect()) {
            // В строгом JSON красная ошибка комментария важнее
            // пассивной черты; осознанное Ctrl-наведение остаётся активным.
            underline(
                painter,
                rect,
                color(if focused {
                    palette.link
                } else {
                    palette.comment_link_idle
                }),
            );
        }
    };
    if let Some(map) = visual.fold_map() {
        map.comment_link_rects(&visual.galley, origin, links, paint);
    } else {
        let visible = visual.range();
        for range in intersections(links, visible.clone()) {
            if let Some(rect) = visible_rect(
                &visual.galley,
                visible.start,
                range,
                origin,
                Rect::EVERYTHING,
            ) {
                paint(range, rect);
            }
        }
    }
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
    use eframe::egui::{FontId, RawInput, vec2};

    #[test]
    fn comment_link_intersections_keep_utf8_ranges_and_clip_document_bounds() {
        let links = [2..5, 6..18, 30..50, 51..60];
        assert_eq!(
            intersections(&links, 5..38).cloned().collect::<Vec<_>>(),
            [6..18, 30..50]
        );
        assert!(intersections(&links, 18..30).next().is_none());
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
