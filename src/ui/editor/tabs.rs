//! Геометрия прокручиваемой ленты вкладок и сокращение имён файлов.
use std::sync::Arc;

use eframe::egui::{Color32, FontId, Galley, Id, Painter, Rect, Ui, epaint::text::CharIndex};
use unicode_segmentation::UnicodeSegmentation;

use crate::{presentation::EditorModel, theme::metrics, workspace::FileId};

use super::scroll;

pub(super) const LABEL_X: f32 = metrics::TAB_LABEL_INSET + metrics::TAB_LABEL_CONTENT_LEFT;
pub(super) const TEXT_X: f32 = LABEL_X + metrics::TAB_ICON_SIZE + metrics::TAB_ICON_TEXT_GAP;
const TRAILING: f32 =
    metrics::TAB_LABEL_CONTENT_RIGHT + metrics::TAB_ICON_SIZE + metrics::TAB_LABEL_INSET;
const MAX_TAB_WIDTH: f32 = 300.;
const MIN_TAB_WIDTH: f32 = TEXT_X + TRAILING + 38.;
const NEIGHBOR_LANE: f32 = 75.;

pub(super) fn tab_limit(viewport_width: f32) -> f32 {
    // Полное имя одной вкладки не съедает всю ленту. Если хватает места,
    // справа от неё остаётся место ещё хотя бы для одной короткой вкладки.
    let available = (viewport_width - metrics::TAB_FIRST_OFFSET).max(0.);
    (available - NEIGHBOR_LANE)
        .clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
        .min(available)
}

#[derive(Clone, Copy, PartialEq)]
struct RevealKey {
    epoch: u64,
    selected: Option<FileId>,
    log: Option<u64>,
    board: Option<msstudio::projects::ServerRootId>,
    physical_width: f32,
    scale: f32,
}

pub(super) fn reveal(ui: &Ui, model: &EditorModel, rect: Rect) -> bool {
    if !ui.is_enabled() {
        return false;
    }
    let scale = ui.pixels_per_point();
    let key = RevealKey {
        epoch: model.epoch,
        selected: model.tabs.iter().find(|tab| tab.selected).map(|tab| tab.id),
        log: model
            .log
            .as_ref()
            .filter(|log| log.active)
            .map(|log| log.id),
        board: model
            .plugin_board
            .as_ref()
            .filter(|tab| tab.selected)
            .map(|tab| tab.root),
        physical_width: (rect.width() * scale).round(),
        scale,
    };
    ui.ctx().data_mut(|data| {
        let id = Id::unique("editor-tabs-last-selection");
        let previous = data.get_temp::<RevealKey>(id);
        if let Some(previous) = previous
            && previous.epoch != key.epoch
        {
            scroll::tabs::clear(data, "editor-tabs", previous.epoch);
        }
        data.insert_temp(id, key);
        previous != Some(key)
    })
}

pub(super) fn natural_name(painter: &Painter, name: &str) -> Arc<Galley> {
    painter.layout_no_wrap(
        name.to_owned(),
        FontId::proportional(metrics::BODY_SIZE),
        Color32::PLACEHOLDER,
    )
}

pub(super) fn width(natural: &Galley, limit: f32) -> f32 {
    (TEXT_X + natural.size().x + TRAILING).min(limit)
}

pub(super) fn fit_name(painter: &Painter, natural: Arc<Galley>, width: f32) -> Option<Arc<Galley>> {
    if natural.size().x <= width {
        return Some(natural);
    }
    let name = natural.text();
    // Последнее расширение оставляем после многоточия, если оно помещается.
    // Для dotfile начальная точка не считается расширением.
    let suffix = name
        .rfind('.')
        .filter(|&dot| dot > 0 && dot + 1 < name.len())
        .map_or("", |dot| &name[dot..]);
    let ellipsis = natural_name(painter, &format!("…{suffix}"));
    let (ellipsis, suffix) = if ellipsis.size().x <= width {
        (ellipsis, suffix)
    } else {
        (natural_name(painter, "…"), "")
    };
    if ellipsis.size().x > width {
        return None;
    }
    let Some(row) = natural.rows.first() else {
        return Some(ellipsis);
    };
    let mut chars = 0;
    let mut prefix = 0;
    let limit = width - ellipsis.size().x;
    for (offset, cluster) in name[..name.len() - suffix.len()].grapheme_indices(true) {
        chars += cluster.chars().count();
        if row.x_offset(CharIndex(chars)) > limit {
            break;
        }
        prefix = offset + cluster.len();
    }
    if prefix == 0 {
        return Some(ellipsis);
    }
    let fitted = natural_name(painter, &format!("{}…{suffix}", &name[..prefix]));
    // Кернинг на новом стыке также учитывается: текст не вылезает под крестик.
    if fitted.size().x <= width {
        Some(fitted)
    } else {
        Some(ellipsis)
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, RawInput};

    use super::*;

    #[test]
    fn long_filename_keeps_extension_and_does_not_split_graphemes() {
        let ctx = Context::default();
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            let name = "e\u{301}".repeat(50) + ".yml";
            let limited = tab_limit(230.);
            assert!(limited < 230. - metrics::TAB_FIRST_OFFSET);
            let natural = natural_name(painter, &name);
            assert_eq!(width(&natural, limited), limited);
            let label_width = limited - TEXT_X - TRAILING;
            let fit = fit_name(painter, natural, label_width).unwrap();
            let prefix = fit.text().strip_suffix("….yml").unwrap();
            assert!(!prefix.is_empty());
            assert!(prefix.graphemes(true).all(|part| part == "e\u{301}"));
            assert!(fit.size().x <= label_width);
            assert!(fit_name(painter, natural_name(painter, &name), 1.).is_none());
        })
        .drop_without_applying_deltas();
    }
}
