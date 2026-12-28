//! Геометрия viewport, видимый снимок и покраска VT-сетки.
use super::{
    Color32, Flags, FontId, FrameOwner, Grid, Key, Localization, Mode, Modifiers, Palette, Pane,
    RGB, Rect, Request, Screen, Sense, Shape, Size, Status, Stroke, TerminalModel, Ui, color, egui,
    input, links, metrics, nerd_font, pos2, pure_ctrl, scrollbar, vec2,
};
use crate::{
    presentation::Icon,
    ui::{
        action_popup::{self, Entry, Trigger},
        keymap,
    },
};
use msstudio::keymap::ActionId;
use std::time::Duration;

impl Pane {
    pub fn draw(
        &self,
        ui: &mut Ui,
        body: Rect,
        model: &TerminalModel,
        localization: Localization,
        palette: &Palette,
        actions: &mut Vec<crate::presentation::Action>,
    ) {
        let owner = model.input_owner && !self.changes_owner();
        let track = scrollbar::track(body);
        // Стабильный gutter: появление истории не меняет размеры PTY и не
        // запускает reflow. Ни текстовые ячейки, ни их hit-test не лежат под ним.
        let body = body.shrink(5.).with_max_x(track.left());
        if !body.is_positive() {
            self.cancel_local_drag();
            self.grid.set(None);
            self.scrollbar.borrow_mut().cancel();
            return;
        }
        let font = FontId::monospace(metrics::BODY_SIZE);
        let width = ui
            .painter()
            .layout_no_wrap("M".into(), font.clone(), Color32::WHITE)
            .size()
            .x
            .max(1.);
        let cell = vec2(width, metrics::TERMINAL_LINE_HEIGHT);
        let size = Size::new(
            (body.width() / cell.x).floor() as u16,
            (body.height() / cell.y).floor() as u16,
            (cell.x * ui.pixels_per_point()).round() as u16,
            (cell.y * ui.pixels_per_point()).round() as u16,
        );
        let grid = Grid {
            rect: Rect::from_min_size(
                body.min,
                vec2(
                    f32::from(size.columns) * cell.x,
                    f32::from(size.rows) * cell.y,
                ),
            )
            .intersect(body),
            cell,
            cols: size.columns as usize,
            rows: size.rows as usize,
        };
        self.size.set(size);
        self.grid.set(Some(grid));
        let response = ui.interact(
            body,
            ui.make_persistent_id(("terminal-screen", self.sessions.active_id(self.group))),
            Sense::click_and_drag(),
        );
        let take_focus = ui.is_enabled()
            && !model.active
            && (response.clicked() || response.is_pointer_button_down_on());
        if take_focus {
            actions.push(model.focus_action);
        }
        let pointer_owner = if owner {
            FrameOwner::Active
        } else if take_focus && !self.changes_owner() {
            FrameOwner::TakingFocus
        } else {
            FrameOwner::None
        };
        let Some(session) = self.session() else {
            self.cancel_local_drag();
            self.scrollbar.borrow_mut().cancel();
            let painter = ui.painter().with_clip_rect(body);
            let foreground = color(palette.muted);
            let galley = painter.layout(
                self.status_text(localization),
                font,
                foreground,
                body.width(),
            );
            painter.galley(body.left_top(), galley, foreground);
            return;
        };
        if ui.is_enabled() && self.active_live() {
            session.resize(size);
        }
        let mut cache = self.screen.borrow_mut();
        if ui.is_enabled() || cache.is_none() {
            if let Some(screen) = session.screen(cache.is_none()) {
                self.nerd_font.request_if_needed(ui.ctx(), &screen);
                *cache = Some(screen);
            }
            if session.dirty() && ui.is_enabled() && self.active_live() {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
        let Some(screen) = cache.as_ref() else {
            self.cancel_local_drag();
            self.scrollbar.borrow_mut().cancel();
            return;
        };
        // An inactive tab may have exited at its previous dimensions. Keep
        // its exact screen/history navigable in the clipped view; no UI reflow
        // and no resize RPC to an already stopped worker.
        let grid = if !self.active_live() {
            Grid {
                rect: Rect::from_min_size(
                    body.min,
                    vec2(screen.columns as f32 * cell.x, screen.rows as f32 * cell.y),
                )
                .intersect(body),
                cols: screen.columns,
                rows: screen.rows,
                cell,
            }
        } else {
            grid
        };
        self.grid.set(Some(grid));
        let painter = ui.painter().with_clip_rect(body);
        painter.rect_filled(body, 0., rgb(screen.background));
        // Fixed terminal cells: background runs and same-style ASCII glyph runs.
        let links_enabled = !screen.mode.contains(Mode::ALT_SCREEN)
            && (!self.active_running() || !screen.mode.intersects(Mode::MOUSE_MODE));
        let hovered_link = (links_enabled
            && ui.is_enabled()
            && ui.ctx().input(|i| i.focused)
            && !egui::Popup::is_any_open(ui.ctx())
            && response.contains_pointer()
            && screen.columns == grid.cols
            && screen.rows == grid.rows)
            .then(|| ui.input(|i| i.pointer.hover_pos()))
            .flatten()
            .and_then(|pos| links::hit(screen, grid, pos));
        let nerd = self.nerd_font.font(ui.ctx(), metrics::BODY_SIZE);
        paint_screen(
            &painter,
            grid,
            screen,
            nerd.as_ref(),
            CaretPaint::for_status(&session.status(), model.active),
            (links_enabled, hovered_link),
            color(palette.editor.link),
        );
        if let Some(link) = hovered_link {
            if ui.input(|i| pure_ctrl(i.modifiers)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if link.osc {
                response.clone().on_hover_text(&link.address);
            }
        }
        // Failure before any terminal output is visible even in a narrow
        // header filled with four tabs. Existing output stays intact.
        if matches!(session.status(), Status::Failed(_))
            && screen
                .cells
                .iter()
                .all(|cell| cell.character == ' ' && cell.combining.is_empty())
        {
            let galley = painter.layout(
                self.status_text(localization),
                FontId::proportional(metrics::BODY_SIZE),
                color(palette.warning),
                (body.width() - 12.).max(1.),
            );
            painter.galley(body.min + vec2(6., 6.), galley, color(palette.warning));
        }
        if ui.is_enabled()
            && owner
            && self.active_running()
            && ui.ctx().input(|i| i.focused)
            && !egui::Popup::is_any_open(ui.ctx())
            && let Some(cursor) = screen.cursor
        {
            let cursor_rect = Rect::from_min_size(
                grid.rect.min
                    + vec2(
                        cursor.column as f32 * grid.cell.x,
                        cursor.row as f32 * grid.cell.y,
                    ),
                grid.cell,
            )
            .intersect(body);
            let global = ui
                .ctx()
                .layer_transform_to_global(ui.layer_id())
                .unwrap_or_default();
            ui.output_mut(|out| {
                out.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Terminal,
                    rect: global * body,
                    cursor_rect: global * cursor_rect,
                    should_interrupt_composition: false,
                })
            });
            let keys = self.keys.borrow();
            if !keys.preedit.is_empty() {
                let galley = painter.layout_no_wrap(
                    keys.preedit.clone(),
                    FontId::monospace(metrics::BODY_SIZE),
                    rgb(palette.terminal.foreground),
                );
                let rect = Rect::from_min_size(cursor_rect.min, galley.size());
                painter.rect_filled(rect, 0., color(palette.alternate));
                painter.galley(rect.min, galley, rgb(palette.terminal.foreground));
                painter.hline(
                    rect.x_range(),
                    rect.bottom() - 1.,
                    Stroke::new(1., rgb(palette.terminal.foreground)),
                );
            }
        }
        // Область scrollbar не принадлежит response сетки. Старый захват
        // выделения/SGR сохраняет право на release, новый захват полосы не
        // передаёт события в терминальную мышь даже при выходе за её границы.
        ui.painter().rect_filled(track, 0., rgb(screen.background));
        let scrollbar_view = scrollbar::View {
            track,
            tab: self.sessions.active_id(self.group).expect("active session"),
            screen,
            palette,
            interactive: ui.is_enabled()
                && !self.changes_owner()
                && ui.ctx().input(|i| i.focused)
                && !egui::Popup::is_any_open(ui.ctx())
                && self.drag.get().is_none(),
            active: model.input_owner,
            cell_height: grid.cell.y,
        };
        let scrollbar_claimed = self
            .scrollbar
            .borrow_mut()
            .draw(ui, scrollbar_view, |action| session.scrollback(action));
        if screen.columns != grid.cols || screen.rows != grid.rows {
            self.cancel_local_drag();
        }
        if !scrollbar_claimed
            && ui.is_enabled()
            && pointer_owner != FrameOwner::None
            && ui.ctx().input(|i| i.focused)
            && !egui::Popup::is_any_open(ui.ctx())
            && screen.columns == grid.cols
            && screen.rows == grid.rows
        {
            self.pointer(ui, &response, grid, screen, pointer_owner);
        } else if (screen.columns != grid.cols || screen.rows != grid.rows)
            && let Some(drag) = self.drag.take().filter(|d| d.report)
            && let Some(button) = input::mouse(drag.button)
            && let Some(data) = input::report(
                drag.mode,
                button,
                drag.last.column,
                drag.last.row,
                Modifiers::NONE,
                true,
                false,
            )
        {
            self.send(data);
        }
        if scrollbar_claimed
            || !ui.is_enabled()
            || pointer_owner == FrameOwner::None
            || screen.columns != grid.cols
            || screen.rows != grid.rows
            || !ui.ctx().input(|i| i.focused)
            || egui::Popup::is_any_open(ui.ctx())
        {
            self.cancel_local_drag();
        }
        if scrollbar_claimed
            || !ui.is_enabled()
            || !owner
            || !links_enabled
            || screen.columns != grid.cols
            || screen.rows != grid.rows
            || !ui.ctx().input(|i| i.focused)
            || egui::Popup::is_any_open(ui.ctx())
        {
            self.links.borrow_mut().clear();
        }
        if !scrollbar_claimed
            && ui.is_enabled()
            && owner
            && (!self.active_running() || !screen.mode.intersects(Mode::MOUSE_MODE))
        {
            let request = self.sessions.active_id(self.group).and_then(|tab| {
                action_popup::context_menu(&response, Trigger::Widget, palette, || {
                    let shortcut = |action| {
                        let label = keymap::label(&response.ctx, action);
                        (!label.is_empty()).then_some(label)
                    };
                    vec![
                        Entry::Command {
                            label: localization.text(Key::TerminalCopy),
                            icon: Some(Icon::Copy),
                            enabled: true,
                            shortcut: shortcut(ActionId::TerminalCopy),
                            action: Request::Copy(tab),
                        },
                        Entry::Command {
                            label: localization.text(Key::TerminalPaste),
                            icon: Some(Icon::Paste),
                            enabled: self.active_running(),
                            shortcut: shortcut(ActionId::TerminalPaste),
                            action: Request::Paste(tab),
                        },
                    ]
                })
            });
            if request.is_some() {
                self.request.set(request);
            }
        }
    }
}

pub(super) fn rgb(c: RGB) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CaretPaint {
    Hidden,
    Inactive,
    Active,
}

impl CaretPaint {
    pub(super) fn for_status(status: &Status, active: bool) -> Self {
        if !status.accepts_input() {
            Self::Hidden
        } else if active {
            Self::Active
        } else {
            Self::Inactive
        }
    }
}

pub(super) fn paint_screen(
    painter: &egui::Painter,
    grid: Grid,
    screen: &Screen,
    nerd: Option<&FontId>,
    caret: CaretPaint,
    links: (bool, Option<&msstudio::terminal::TerminalLink>),
    blue: Color32,
) {
    let (links_enabled, hovered) = links;
    let link_at = |i: usize| {
        let c = &screen.cells[i];
        (links_enabled && !screen.links.is_empty())
            .then(|| screen.link_at(c.row, c.column))
            .flatten()
    };
    let rect_for = |row: usize, col: usize, width: usize| {
        Rect::from_min_size(
            grid.rect.min + vec2(col as f32 * grid.cell.x, row as f32 * grid.cell.y),
            vec2(width as f32 * grid.cell.x, grid.cell.y),
        )
    };
    let mut index = 0;
    while index < screen.cells.len() {
        let cell = &screen.cells[index];
        let color = cell.background;
        let mut end = index + 1;
        while end < screen.cells.len()
            && screen.cells[end].row == cell.row
            && screen.cells[end].column == screen.cells[end - 1].column + 1
            && screen.cells[end].background == color
        {
            end += 1;
        }
        if color != screen.background {
            painter.rect_filled(rect_for(cell.row, cell.column, end - index), 0., rgb(color));
        }
        index = end;
    }
    // Снимок завершённого PTY хранит курсор последнего кадра. Не рисуем
    // его и не инвертируем цвет ячейки, если процесс уже не принимает ввод.
    let cursor = if caret == CaretPaint::Hidden {
        None
    } else {
        screen.cursor
    };
    let active = caret == CaretPaint::Active;
    if let Some(c) = cursor {
        let rect = rect_for(c.row, c.column, 1);
        let color = rgb(c.color);
        match c.shape {
            Shape::Block if active => {
                painter.rect_filled(rect, 0., color);
            }
            Shape::Block | Shape::HollowBlock => {
                painter.rect_stroke(rect, 0., Stroke::new(1., color), egui::StrokeKind::Inside);
            }
            Shape::Beam => {
                painter.rect_filled(rect.with_max_x(rect.left() + 1.5), 0., color);
            }
            Shape::Underline => {
                painter.rect_filled(rect.with_min_y(rect.bottom() - 1.5), 0., color);
            }
            Shape::Hidden => {}
        }
    }
    let mut i = 0;
    while i < screen.cells.len() {
        let c = &screen.cells[i];
        if c.character == ' '
            && c.combining.is_empty()
            && !c.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
            || c.flags.intersects(
                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
            )
        {
            i += 1;
            continue;
        }
        let under_cursor = active
            && cursor.is_some_and(|cur| {
                cur.shape == Shape::Block && cur.row == c.row && cur.column == c.column
            });
        let linked = link_at(i).is_some();
        let fg = if under_cursor {
            rgb(c.background)
        } else if linked {
            blue
        } else {
            rgb(c.foreground)
        };
        let mut text = String::new();
        text.push(c.character);
        text.extend(c.combining.iter());
        let mut end = i + 1;
        if c.character.is_ascii()
            && c.combining.is_empty()
            && !under_cursor
            && !c
                .flags
                .intersects(Flags::WIDE_CHAR | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        {
            while end < screen.cells.len() {
                let next = &screen.cells[end];
                if next.row != c.row
                    || next.column != screen.cells[end - 1].column + 1
                    || link_at(end).is_some() != linked
                    || next.foreground != c.foreground
                    || next.flags != c.flags
                    || !next.character.is_ascii()
                    || !next.combining.is_empty()
                    || cursor.is_some_and(|cur| {
                        active
                            && cur.shape == Shape::Block
                            && cur.row == next.row
                            && cur.column == next.column
                    })
                {
                    break;
                }
                text.push(next.character);
                end += 1;
            }
        }
        let span = if c.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            end - i
        };
        let rect = rect_for(c.row, c.column, span);
        let font = if c.flags.contains(Flags::BOLD) {
            FontId::new(
                metrics::BODY_SIZE,
                egui::FontFamily::Name(crate::ui::editor::BOLD_BRACE_FONT.into()),
            )
        } else {
            FontId::monospace(metrics::BODY_SIZE)
        };
        let font = if let Some(nerd) = nerd
            && nerd_font::private_use(c.character)
            && painter
                .ctx()
                .fonts_mut(|fonts| fonts.has_glyph(nerd, c.character))
        {
            nerd.clone()
        } else {
            font
        };
        let mut format = egui::TextFormat::simple(font, fg);
        format.italics = c.flags.contains(Flags::ITALIC);
        let mut job = egui::text::LayoutJob::default();
        job.append(&text, 0., format);
        let galley = painter.layout_job(job);
        let y = rect.top() + (rect.height() - galley.size().y) * 0.5;
        painter
            .with_clip_rect(rect.intersect(painter.clip_rect()))
            .galley(pos2(rect.left(), y), galley, fg);
        if c.flags.intersects(Flags::ALL_UNDERLINES) {
            painter.hline(rect.x_range(), rect.bottom() - 2., Stroke::new(1., fg));
        }
        if c.flags.contains(Flags::STRIKEOUT) {
            painter.hline(rect.x_range(), rect.center().y, Stroke::new(1., fg));
        }
        i = end;
    }
    if let Some(link) = hovered {
        // The hovered span already owns this range in this screen snapshot.
        // Hidden cells suppress the underline; no address comparisons are needed.
        for range in screen.visible_link_segments(link) {
            let rect = rect_for(
                range.start / screen.columns,
                range.start % screen.columns,
                range.len(),
            )
            .intersect(painter.clip_rect());
            if rect.is_positive() {
                painter.hline(rect.x_range(), rect.bottom() - 2., Stroke::new(1., blue));
            }
        }
    }
}
