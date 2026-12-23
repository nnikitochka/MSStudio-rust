use eframe::egui::{
    Align2, FontId, Rect, Ui, pos2,
    text::{CCursor, LayoutJob, TextFormat},
    vec2,
};

use crate::{
    localization::{Key, Localization},
    presentation::{ContentRow, ContentSummary},
    theme::{Palette, metrics},
};

use super::super::widgets::{color, text};

pub(super) const ROW_HEIGHT: f32 = 44.;
pub(super) const SUMMARY_HEIGHT: f32 = 24.;

pub(super) fn paint_match(ui: &Ui, rect: Rect, row: &ContentRow, palette: &Palette) {
    // Координаты в строке отображаются отдельно от пути, поэтому очень длинный
    // путь не перекрывает номер найденной строки.
    let first_line = rect.top() + 12.;
    text(
        ui.painter(),
        pos2(rect.right() - 10., first_line),
        Align2::RIGHT_CENTER,
        &format!("{}:{}", row.line, row.column),
        metrics::SMALL_SIZE,
        palette.muted,
    );

    let normal = TextFormat::simple(FontId::monospace(metrics::SMALL_SIZE), color(palette.muted));
    let matched = TextFormat::simple(
        FontId::monospace(metrics::SMALL_SIZE),
        color(palette.warning),
    );
    let mut job = LayoutJob::default();
    job.append(&row.snippet[..row.highlight.start], 0., normal.clone());
    job.append(&row.snippet[row.highlight.clone()], 0., matched);
    job.append(&row.snippet[row.highlight.end..], 0., normal);
    let clip = Rect::from_min_max(
        rect.left_top() + vec2(31., 24.),
        rect.right_bottom() - vec2(10., 0.),
    );
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    let galley = painter.layout_job(job);
    let at = |byte: usize| {
        galley
            .pos_from_cursor(CCursor::new(row.snippet[..byte].chars().count()))
            .left()
    };
    // Даже при широких Unicode-символах перед совпадением подсветка должна
    // попасть в видимый фрагмент, а не только в правую отсечённую часть строки.
    let shift = (at(row.highlight.end) - clip.width())
        .max(0.)
        .min(at(row.highlight.start));
    painter.galley(
        clip.left_top() - vec2(shift, 0.),
        galley,
        color(palette.muted),
    );
}

pub(super) fn summary_text(summary: ContentSummary, localization: Localization) -> String {
    let mut label = localization
        .text(Key::SearchTextFound)
        .replace("{count}", &summary.found.to_string());
    if summary.skipped_files != 0 {
        label.push_str(" · ");
        label.push_str(
            &localization
                .text(Key::SearchTextSkipped)
                .replace("{count}", &summary.skipped_files.to_string()),
        );
    }
    if summary.incomplete_roots != 0 {
        label.push_str(" · ");
        label.push_str(
            &localization
                .text(Key::SearchTextIncompleteRoots)
                .replace("{count}", &summary.incomplete_roots.to_string()),
        );
    }
    if summary.limited {
        label.push_str(" · ");
        label.push_str(localization.text(Key::SearchTextLimit));
    }
    label
}
