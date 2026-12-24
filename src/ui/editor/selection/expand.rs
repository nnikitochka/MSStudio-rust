//! Адаптер диапазонов UTF-8 к TextEdit. Геометрия и обработка
//! текста остаются отдельными; Ctrl+W меняет только диапазон/якорь.

use eframe::egui::{
    Context, Id,
    text::{CCursor, CCursorRange},
    util::IdTypeMap,
};

use crate::workspace::PreviewText;

#[derive(Clone, Copy)]
pub(super) struct Expansion {
    anchor: CCursor,
    range: CCursorRange,
}

impl Expansion {
    pub(super) fn anchor(self) -> CCursor {
        self.anchor
    }
}

fn trace_id(widget: Id) -> Id {
    widget.with("editor-structural-selection")
}

pub(in crate::ui::editor) fn release(data: &mut IdTypeMap, widget: Id) {
    data.remove::<Expansion>(trace_id(widget));
}

pub(super) fn saved(ctx: &Context, widget: Id, range: CCursorRange) -> Option<Expansion> {
    ctx.data_mut(|data| data.get_temp::<Expansion>(trace_id(widget)))
        .filter(|trace| trace.range == range)
}

pub(super) fn store(ctx: &Context, widget: Id, trace: Option<Expansion>) {
    ctx.data_mut(|data| {
        if let Some(trace) = trace {
            data.insert_temp(trace_id(widget), trace);
        } else {
            release(data, widget);
        }
    });
}

pub(in crate::ui::editor) fn keep(ctx: &Context, widget: Id, range: Option<CCursorRange>) {
    ctx.data_mut(|data| {
        if data
            .get_temp::<Expansion>(trace_id(widget))
            .is_some_and(|trace| Some(trace.range) != range)
        {
            release(data, widget);
        }
    });
}

pub(in crate::ui::editor) fn anchor(ctx: &Context, widget: Id, range: CCursorRange) -> CCursor {
    saved(ctx, widget, range).map_or(range.primary, |trace| trace.anchor)
}

pub(super) fn step(
    document: &PreviewText,
    range: &mut CCursorRange,
    trace: &mut Option<Expansion>,
    shrink: bool,
) -> bool {
    let anchor = trace.map_or(range.primary, |trace| trace.anchor);
    let source = &*document.text;
    let byte = |cursor: CCursor| {
        source
            .char_indices()
            .nth(cursor.index.0)
            .map_or(source.len(), |(offset, _)| offset)
    };
    let [start, end] = range.sorted_cursors().map(byte);
    let Some(next) = document.selection_step(byte(anchor), start..end, shrink) else {
        return false;
    };
    let start = CCursor::new(source[..next.start].chars().count());
    let end = start + source[next].chars().count();
    // Сохраняем направление ручного выделения. В структурном режиме
    // каретка IDEA остаётся в исходной точке внутри диапазона.
    *range = if !range.is_empty() && range.is_sorted() {
        CCursorRange::two(end, start)
    } else {
        CCursorRange::two(start, end)
    };
    *trace = (!range.is_empty()).then_some(Expansion {
        anchor,
        range: *range,
    });
    true
}
