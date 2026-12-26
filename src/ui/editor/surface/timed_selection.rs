//! Один timed шаг IDEA от предыдущей визуальной ведущей позиции.
//! Внутренние адреса всегда остаются каноническими UTF-8 байтами.
use eframe::egui::{Pos2, Rect, Ui, vec2};
use unicode_segmentation::GraphemeCursor;

use crate::{presentation::EditorDocument, theme::EditorPalette};

use super::{
    super::{folding, markdown},
    pointer::Hit,
};

/// Extremely far/synthetic pointer positions must not walk unboundedly
/// through expensive Markdown layouts in a single event-loop tick.
const MAX_WRAPPED_STEPS: u32 = 128;

pub(super) fn target(
    ui: &Ui,
    active: &EditorDocument,
    palette: &EditorPalette,
    live: Option<markdown::View>,
    lead: usize,
    delta: [i32; 2],
    cell_width: f32,
) -> Option<Hit> {
    let doc = &active.document;
    if lead > doc.text.len() || !doc.text.is_char_boundary(lead) {
        return None;
    }
    let layout = |row| {
        folding::layout(
            ui.painter(),
            active,
            row,
            None,
            live,
            palette,
            crate::localization::Localization::russian(),
        )
    };
    let mut index = folding::visual(active, doc.line_index(lead));
    let rows = folding::row_count(active);
    let source_index = index;
    let mut visual = layout(index);
    let caret = visual.local_rect(lead)?;
    let x = caret.left() + visual.layout_inset() + delta[0] as f32 * cell_width;
    let mut sub = visual
        .galley
        .rows
        .iter()
        .position(|row| row.rect().y_range().contains(caret.center().y))
        .unwrap_or(0);
    if live.is_some() {
        let mut steps = delta[1].unsigned_abs().min(MAX_WRAPPED_STEPS);
        while steps > 0 {
            let count = visual.galley.rows.len().max(1);
            let remaining = if delta[1] < 0 {
                sub
            } else {
                count.saturating_sub(sub + 1)
            };
            if steps as usize <= remaining {
                sub = (sub as i32 + delta[1].signum() * steps as i32) as usize;
                break;
            }
            steps -= remaining as u32 + 1;
            if delta[1] < 0 {
                let Some(previous) = index.checked_sub(1) else {
                    return Some(Hit::boundary(doc, 0, false));
                };
                index = previous;
            } else {
                if index + 1 == rows {
                    return Some(Hit::eof(doc));
                }
                index += 1;
            }
            visual = layout(index);
            sub = if delta[1] < 0 {
                visual.galley.rows.len().saturating_sub(1)
            } else {
                0
            };
        }
    } else {
        let target = index as i64 + i64::from(delta[1]);
        if target < 0 {
            return Some(Hit::boundary(doc, 0, false));
        }
        if target >= rows as i64 {
            return Some(Hit::eof(doc));
        }
        index = target as usize;
        if index != source_index {
            visual = layout(index);
        }
        sub = 0;
    }
    let row = Rect::from_min_size(
        Pos2::ZERO,
        vec2(
            visual.width(cell_width).max(x + cell_width),
            visual.height(),
        ),
    );
    let origin = visual.origin(row, cell_width);
    let y = visual
        .galley
        .rows
        .get(sub)
        .map_or(visual.galley.size().y * 0.5, |r| r.rect().center().y);
    let point = origin + vec2(x - visual.layout_inset(), y);
    let hit = Hit::from_visual(
        doc,
        &visual,
        origin,
        row,
        point,
        folding::physical(active, index),
        false,
    );
    if hit.byte == lead && index == source_index && (delta[0] != 0 || delta[1] != 0) {
        // A wide grapheme or concealed/soft-wrap boundary may map a
        // one-column step back to the same insertion byte. Never split it,
        // and never get stuck if a genuine neighbouring glyph exists.
        let line = doc.line_range(doc.line_index(lead));
        let source = &doc.text[line.clone()];
        let at = lead.saturating_sub(line.start).min(source.len());
        let mut cursor = GraphemeCursor::new(at, source.len(), true);
        let direction = if delta[1] != 0 { delta[1] } else { delta[0] };
        let next = if direction < 0 {
            cursor.prev_boundary(source, 0)
        } else {
            cursor.next_boundary(source, 0)
        }
        .ok()
        .flatten();
        if let Some(next) = next {
            let byte = line.start + next;
            let byte = folding::projection(active)
                .and_then(|p| p.hidden_at(byte))
                .map_or(byte, |r| {
                    if direction < 0 {
                        r.range().start
                    } else {
                        r.range().end
                    }
                });
            return Some(Hit::timed_at(doc, byte));
        }
        if let Some(byte) = folding::adjacent_boundary(active, lead, direction) {
            return Some(Hit::timed_at(doc, byte));
        }
    }
    Some(hit)
}

/// IDEA relative reveal: one row of vertical context, three columns
/// horizontally, no jump/centering. Clamp margins in a tiny viewport.
pub(super) fn relative(start: f32, extent: f32, offset: f32, size: f32, margin: f32) -> f32 {
    let margin = margin.min((size - extent).max(0.) * 0.5);
    if start < offset + margin {
        (start - margin).max(0.)
    } else if start + extent > offset + size - margin {
        (start + extent + margin - size).max(0.)
    } else {
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn advances_from_previous_visual_lead_across_utf8_and_wrapped_rows() {
        use crate::ui::editor::test_fixture;
        use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
        let ctx = eframe::egui::Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let source = "a🚀b\nxx\na🚀b\nlast";
        let (_, plain) = test_fixture::editor(source, "x.txt", true);
        let markdown_source = format!("{}\nnext", "plain word ".repeat(20));
        let (_, md) = test_fixture::editor(&markdown_source, "x.md", true);
        ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
            let at = 1;
            let right = target(ui, &plain, &ISLAND_DARK.editor, None, at, [1, 0], 8.).unwrap();
            assert!(right.byte > at && source.is_char_boundary(right.byte));
            let down = target(ui, &plain, &ISLAND_DARK.editor, None, at, [0, 2], 8.).unwrap();
            assert_eq!(plain.document.line_index(down.byte), 2);
            let back = target(
                ui,
                &plain,
                &ISLAND_DARK.editor,
                None,
                down.byte,
                [0, -3],
                8.,
            )
            .unwrap();
            assert_eq!(back.byte, 0);
            let view = markdown::View::new(&md, 100., true);
            let wrapped = target(ui, &md, &ISLAND_DARK.editor, Some(view), 0, [0, 3], 8.).unwrap();
            assert!(wrapped.byte > 0);
            assert_eq!(md.document.line_index(wrapped.byte), 0);
            let up = target(
                ui,
                &md,
                &ISLAND_DARK.editor,
                Some(view),
                wrapped.byte,
                [0, -1],
                8.,
            )
            .unwrap();
            assert!(up.byte < wrapped.byte);
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn relative_reveal_preserves_context_without_centering() {
        assert_eq!(relative(60., 20., 0., 100., 20.), 0.);
        assert_eq!(relative(81., 20., 0., 100., 20.), 21.);
        assert_eq!(relative(10., 20., 30., 100., 20.), 0.);
        assert_eq!(relative(30., 20., 0., 20., 20.), 30.);
    }
}
