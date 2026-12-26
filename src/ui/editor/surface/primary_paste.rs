//! PRIMARY из платформенного события: ни системного чтения буфера, ни
//! промежуточного изменения выделения до подтверждения Workspace.

use eframe::egui::{
    Event, ImeEvent, PointerButton, Pos2, Rect, Response, Ui, scroll_area::ScrollAreaOutput,
};
use msstudio::editor_engine::Selection;

use crate::{presentation::EditorInput, theme::metrics, workspace::PreviewText};

use super::{super::viewport::VisualLine, pointer::nearest_grapheme};

pub(super) struct Paste {
    global: Pos2,
    local: Pos2,
    target: Option<usize>,
}

impl Paste {
    pub fn from_input(ui: &Ui, viewport: Rect) -> Option<Self> {
        // egui-winit присылает middle-down, затем снимок PRIMARY в той же
        // точке. Не угадываем цель при смешанном вводе/нескольких кликах.
        let distance = ui
            .ctx()
            .options(|options| options.input_options.max_click_dist);
        let global = ui.input(|input| {
            if input.pointer.primary_down() || input.pointer.secondary_down() {
                return None;
            }
            let mut press = None;
            let mut paste = None;
            for event in &input.events {
                match event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Middle,
                        pressed: true,
                        ..
                    } if press.is_none() && paste.is_none() => {
                        press = Some(*pos);
                    }
                    Event::MiddleClickPaste { pos, text }
                        if press == Some(*pos) && paste.is_none() && !text.is_empty() =>
                    {
                        paste = Some(*pos);
                    }
                    Event::PointerButton {
                        button: PointerButton::Middle,
                        pressed: false,
                        ..
                    }
                    | Event::ModifiersChanged(_)
                    | Event::WindowFocused(true)
                    | Event::Key { pressed: false, .. } => {}
                    Event::PointerMoved(to)
                        if press.is_none_or(|from: Pos2| from.distance(*to) <= distance) => {}
                    Event::Ime(ImeEvent::Preedit { text, .. }) if text.is_empty() => {}
                    _ => return None,
                }
            }
            paste
        })?;
        let local = ui
            .ctx()
            .layer_transform_from_global(ui.layer_id())
            .map_or(global, |transform| transform * global);
        viewport.contains(local).then_some(Self {
            global,
            local,
            target: None,
        })
    }

    pub fn hit_row(
        &mut self,
        ui: &Ui,
        visual: &VisualLine,
        document: &PreviewText,
        row: &Response,
        origin: Pos2,
        index: usize,
    ) {
        self.hit_mapped(
            ui,
            row,
            (
                index == 0,
                visual.last_source_row(index) + 1 == document.line_count(),
            ),
            document.text.len(),
            |position| {
                let byte = visual.hit(position, origin).0;
                let index = if visual.fold_map().is_some() {
                    document.line_index(byte)
                } else {
                    index
                };
                nearest_grapheme(document, visual, origin, position, index, byte)
            },
        );
    }

    pub fn hit_mapped(
        &mut self,
        ui: &Ui,
        row: &Response,
        (first, last): (bool, bool),
        text_len: usize,
        source_hit: impl FnOnce(Pos2) -> usize,
    ) {
        if self.target.is_some() {
            return;
        }
        let visible = ui.clip_rect();
        if row.rect.intersect(visible).contains(self.local) && row.contains_pointer() {
            self.target = Some(source_hit(self.local));
        } else {
            let before = first && self.local.y < row.rect.top();
            let after = last && self.local.y >= row.rect.bottom();
            if (before || after)
                && visible.contains(self.local)
                && ui.rect_contains_pointer(visible)
            {
                self.target = Some(if before { 0 } else { text_len });
            }
        }
    }

    pub fn contains_in(&self, bounds: Rect) -> bool {
        bounds.contains(self.local)
    }

    pub fn exclude_scrollbar(&mut self, scroll: &ScrollAreaOutput<()>, vertical_start: f32) {
        // Плавающие полосы не уменьшают clip содержимого. Нажатие на
        // их активную область не является нажатием текста под полосой.
        let rect = scroll.inner_rect;
        let width = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
        if !rect.contains(self.local)
            || scroll.content_size.y > rect.height()
                && self.local.y >= vertical_start
                && self.local.x >= rect.right() - width
            || scroll.content_size.x > rect.width() && self.local.y >= rect.bottom() - width
        {
            self.target = None;
        }
    }

    pub fn command(self, ui: &Ui, source: Selection) -> Option<EditorInput> {
        let target = self.target?;
        let text = ui.input_mut(|input| {
            let mut selected = None;
            input.events.retain_mut(|event| {
                if let Event::MiddleClickPaste { pos, text } = event
                    && *pos == self.global
                    && selected.is_none()
                {
                    selected = Some(std::mem::take(text));
                    false
                } else {
                    true
                }
            });
            selected
        })?;
        (!text.is_empty()).then_some(EditorInput::PastePrimaryAt {
            source,
            target,
            text,
        })
    }

    #[cfg(test)]
    pub(super) fn set_test_target(&mut self, byte: usize) {
        self.target = Some(byte);
    }
}
