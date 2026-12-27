//! Меню контекстных подсказок. Редактор остаётся владельцем ввода и документа.
use eframe::egui::{
    self, Align2, Context, Event, FontId, Frame, Id, Key, Modifiers, Rect, ScrollArea, Sense,
    Stroke, pos2, vec2,
};

use crate::{
    localization::Key as Label,
    presentation::{
        CompletionCandidate, CompletionItems, CompletionOutcome, CompletionTarget, EditorBatch,
        EditorInput, EditorMove, NotificationSource,
    },
    theme::metrics,
    ui::{
        Studio,
        icons::{Icon, glyph},
        scroll::IslandScrollArea,
        widgets::color,
    },
    workspace::TextSource,
};

#[derive(Default)]
pub(in crate::ui) struct CompletionUi {
    requested: Option<CompletionTarget>,
    popup: Option<Popup>,
    sort_by_name: bool,
}

struct Popup {
    items: CompletionItems,
    matches: Vec<usize>,
    selected: usize,
    last_clicked: Option<usize>,
    selection_touched: bool,
    offset: f32,
    visible_rows: usize,
    viewport_height: Option<f32>,
    row_height: f32,
    scroll_to: Option<f32>,
    width: f32,
    above: bool,
    rect: Option<Rect>,
    /// Действительно нарисованные hit-targets предыдущего кадра, включая
    /// клиппинг строк и исключая бегунок. Индекс относится к каталогу,
    /// а не к фильтруемому matches: экран ещё мог не успеть обновиться.
    row_hits: Vec<(Rect, usize)>,
    options_open: bool,
    options_rect: Option<Rect>,
    sort_by_name: bool,
    empty_hint: bool,
}

#[derive(Clone, Copy)]
enum Navigation {
    Up,
    Down,
    PageUp,
    PageDown,
}

impl Popup {
    fn new(items: CompletionItems) -> Self {
        let matches = items.matching_indices();
        let empty_hint = matches.is_empty();
        Self {
            items,
            matches,
            selected: 0,
            last_clicked: None,
            selection_touched: false,
            offset: 0.,
            visible_rows: metrics::COMPLETION_VISIBLE_ROWS,
            viewport_height: None,
            row_height: metrics::COMPLETION_ROW_HEIGHT,
            scroll_to: Some(0.),
            width: 0.,
            above: false,
            rect: None,
            row_hits: Vec::new(),
            options_open: false,
            options_rect: None,
            sort_by_name: false,
            empty_hint,
        }
    }

    fn selected_index(&self) -> Option<usize> {
        self.matches.get(self.selected).copied()
    }

    /// Список IDEA циклический, прокрутка сохраняет две соседние строки
    /// только у соответствующей границы, а не центрирует каждое выделение.
    fn navigate(&mut self, movement: Navigation) {
        let count = self.matches.len();
        if count == 0 {
            return;
        }
        self.selection_touched = true;
        let mut offset = self.scroll_to.unwrap_or(self.offset);
        let last = count - 1;
        let row = self.row_height;
        let height = self
            .viewport_height
            .unwrap_or(self.visible_rows as f32 * row);
        let down = matches!(movement, Navigation::Down | Navigation::PageDown);
        let paging = matches!(movement, Navigation::PageUp | Navigation::PageDown);
        if paging {
            // Swing JList считает и частично видимые строки на обеих
            // границах. PageUp/Down оставляет одну общую строку страницы.
            let first = (offset / row).floor() as usize;
            let last_exclusive = (((offset + height) / row).ceil() as usize).min(count);
            let page = last_exclusive.saturating_sub(first + 1);
            self.selected = if down {
                self.selected.saturating_add(page).min(last)
            } else {
                self.selected.saturating_sub(page)
            };
            offset = if down {
                first.saturating_add(page).min(last)
            } else {
                first.saturating_sub(page)
            } as f32
                * row;
        } else {
            self.selected = if down {
                (self.selected + 1) % count
            } else {
                self.selected.checked_sub(1).unwrap_or(last)
            };
        }
        let top = self
            .selected
            .saturating_sub(if paging || down { 0 } else { 2 }) as f32
            * row;
        let bottom = (self.selected + if !paging && down { 3 } else { 1 }).min(count) as f32 * row;
        if top < offset {
            offset = top;
        } else if bottom > offset + height {
            offset = bottom - height;
        }
        self.scroll_to = Some(offset.clamp(0., (count as f32 * row - height).max(0.)));
    }

    fn select_row(&mut self, index: usize) {
        self.selected = index;
        self.selection_touched = true;
        self.close_options();
    }

    fn row_at(&self, pos: egui::Pos2) -> Option<usize> {
        self.row_hits
            .iter()
            .find_map(|&(rect, index)| rect.contains(pos).then_some(index))
    }

    /// Нажатие по видимой строке может прийти вместе с последующей клавишей.
    /// Применяем его до выбора клавишей, а не после отрисовки списка.
    /// Координаты относятся к действительно показанному кадру, даже если
    /// в очереди до щелчка уже есть прокрутка или изменение префикса.
    fn click_before_key(&self, events: &[Event]) -> Option<usize> {
        let mut selected = None;
        for event in events {
            if let Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } = event
            {
                selected = Some(self.row_at(*pos)?);
            }
        }
        selected
    }

    fn close_options(&mut self) {
        self.options_open = false;
        self.options_rect = None;
    }

    fn toggle_sort(&mut self) -> bool {
        self.sort_by_name = !self.sort_by_name;
        self.refilter();
        self.close_options();
        self.sort_by_name
    }

    fn refilter(&mut self) {
        self.last_clicked = None;
        let previous = self
            .selection_touched
            .then(|| self.selected_index())
            .flatten();
        self.matches = self.items.matching_indices();
        // Алфавитный режим меняет порядок строк, но не лучший результат
        // по префиксу, от которого зависит Enter без ручного выбора.
        let best = self.matches.first().copied();
        if self.sort_by_name {
            self.matches.sort_unstable_by(|&a, &b| {
                self.items.candidates[a]
                    .name
                    .cmp(&self.items.candidates[b].name)
            });
        }
        let position = |index| self.matches.iter().position(|&i| i == index);
        self.selected = previous
            .and_then(position)
            .or_else(|| best.and_then(position))
            .unwrap_or(0);
        self.offset = 0.;
        self.scroll_to = Some(self.selected.saturating_sub(1) as f32 * self.row_height);
    }
}

impl CompletionUi {
    pub(in crate::ui) fn close(&mut self) {
        self.requested = None;
        self.popup = None;
    }

    pub(super) fn anchor_start(&self, owner: Id) -> Option<usize> {
        let target = self.requested.as_ref()?;
        if super::surface::widget_id(target.epoch, target.id, target.generation) != owner {
            return None;
        }
        let popup = self.popup.as_ref()?;
        (!popup.empty_hint).then_some(popup.items.range.start)
    }

    pub(super) fn bounds(&self, owner: Id) -> [Option<Rect>; 2] {
        if self.anchor_start(owner).is_none() {
            return [None, None];
        }
        self.popup
            .as_ref()
            .map_or([None, None], |popup| [popup.rect, popup.options_rect])
    }
}

fn anchor_id() -> Id {
    Id::unique("editor-key-completion-anchor")
}

pub(super) fn remember_anchor(ctx: &Context, owner: Id, rect: Rect) {
    ctx.data_mut(|data| data.insert_temp(anchor_id(), (owner, rect)));
}

pub(in crate::ui) struct EditGuard {
    target: CompletionTarget,
    before: TextSource,
}

impl Studio {
    // Только штатные операции редактора с префиксом. Любая другая команда
    // закрывает lookup; доказательство точного диапазона выполняет модель.
    pub(in crate::ui) fn completion_before_edit(
        &mut self,
        input: &EditorBatch,
    ) -> Option<EditGuard> {
        let popup = self.completion.popup.as_ref()?;
        let target = self.completion.requested.as_ref()?;
        if input.id != target.id
            || input.epoch != target.epoch
            || input.generation != target.generation
            || input.revision != target.revision
        {
            self.completion.close();
            return None;
        }
        let allowed = input.commands.iter().all(|command| match command {
            EditorInput::Type(text) => text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            EditorInput::Backspace => target.caret > popup.items.range.start,
            EditorInput::Move {
                direction: EditorMove::Left | EditorMove::Right,
                extend: false,
            }
            | EditorInput::EndTyping
            | EditorInput::PublishSelection
            | EditorInput::Copy
            | EditorInput::ScrollRows(_) => true,
            _ => false,
        });
        if !allowed {
            self.completion.close();
            return None;
        }
        let before = self.presentation.completion_snapshot(target)?;
        Some(EditGuard {
            target: target.clone(),
            before,
        })
    }

    pub(in crate::ui) fn completion_after_edit(&mut self, guard: EditGuard) {
        let Some(popup) = &mut self.completion.popup else {
            return;
        };
        let old_prefix = popup.items.prefix.clone();
        let Some(target) =
            self.presentation
                .refresh_completion(&guard.target, &guard.before, &mut popup.items)
        else {
            self.completion.close();
            return;
        };
        if popup.items.prefix != old_prefix {
            if popup.empty_hint {
                self.completion.close();
                return;
            }
            popup.refilter();
        }
        self.completion.requested = Some(target);
    }

    pub(in crate::ui) fn poll_completion(&mut self, ctx: &Context) {
        let Some((target, outcome)) = self.project_io.take_key_completion() else {
            return;
        };
        if self.completion.requested.as_ref() != Some(&target)
            || !self.presentation.completion_current(&target)
        {
            return;
        }
        match outcome {
            CompletionOutcome::NoContext => self.completion.close(),
            CompletionOutcome::Unavailable(detail) => {
                self.completion.close();
                self.presentation
                    .notify_error(NotificationSource::Extensions, detail);
            }
            CompletionOutcome::Ready(items) => {
                let mut popup = Popup::new(items);
                popup.sort_by_name = self.completion.sort_by_name;
                if popup.sort_by_name {
                    popup.refilter();
                }
                self.completion.popup = Some(popup);
            }
        }
        ctx.request_repaint();
    }

    pub(in crate::ui) fn completion_input(&mut self, ctx: &Context) {
        ctx.data_mut(|data| data.remove::<(Id, Rect)>(anchor_id()));
        let owned = self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && self
                .presentation
                .editor_input_target()
                .is_some_and(|(target, editable)| {
                    editable
                        && super::surface::typing_has_owner(ctx, &target)
                        && !super::surface::composition_active(
                            ctx,
                            super::surface::widget_id(target.epoch, target.id, target.generation),
                        )
                });
        if !owned
            || self
                .completion
                .requested
                .as_ref()
                .is_some_and(|target| !self.presentation.completion_current(target))
        {
            self.completion.close();
        }
        if !owned {
            return;
        }
        if self
            .completion
            .popup
            .as_ref()
            .is_some_and(|popup| popup.empty_hint)
            && ctx.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Key { pressed: true, .. }
                            | Event::Text(_)
                            | Event::MouseWheel { .. }
                            | Event::PointerButton { pressed: true, .. }
                    )
                })
            })
        {
            self.completion.close();
        }
        if self.completion.requested.is_some() {
            if self.completion.popup.as_ref().is_some_and(|popup| {
                ctx.input(|input| {
                    input.pointer.any_pressed()
                        && input.pointer.interact_pos().is_some_and(|pos| {
                            !popup.rect.is_some_and(|rect| rect.contains(pos))
                                && !popup.options_rect.is_some_and(|rect| rect.contains(pos))
                        })
                })
            }) {
                self.completion.close();
                return;
            }
            self.handle_lookup_keys(ctx);
        }
        let trigger = ctx.input_mut(|input| {
            let mut consumed = false;
            let mut paired = false;
            input.events.retain(|event| {
                let trigger = matches!(event, Event::Key { key: Key::Space, pressed: true, modifiers, .. } if modifiers.ctrl && !modifiers.shift && !modifiers.alt && !modifiers.mac_cmd);
                let text = paired && matches!(event, Event::Text(text) if text == " ");
                paired = trigger;
                consumed |= trigger;
                !trigger && !text
            });
            consumed
        });
        if trigger && self.completion.popup.is_none() && !self.project_io.completion_pending() {
            self.completion.close();
            if let Some(request) = self
                .presentation
                .completion_request(self.project_io.build_pending())
            {
                self.completion.requested = Some(request.target.clone());
                self.project_io
                    .submit_key_completion(&self.io_host, request);
            }
        }
    }

    fn handle_lookup_keys(&mut self, ctx: &Context) {
        let mut clicked_candidate = None;
        while self.completion.requested.is_some() {
            let list_open = self
                .completion
                .popup
                .as_ref()
                .is_some_and(|popup| !popup.empty_hint);
            let options_open = self
                .completion
                .popup
                .as_ref()
                .is_some_and(|popup| popup.options_open);
            let next = ctx.input(|input| {
                input.events.iter().enumerate().find_map(|(index, event)| {
                    let Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = event
                    else {
                        return None;
                    };
                    if *modifiers != Modifiers::NONE {
                        return None;
                    }
                    (matches!(key, Key::Escape)
                        || options_open
                            && matches!(
                                key,
                                Key::Space | Key::Enter | Key::Tab | Key::ArrowUp | Key::ArrowDown
                            )
                        || list_open
                            && matches!(
                                key,
                                Key::ArrowUp
                                    | Key::ArrowDown
                                    | Key::PageUp
                                    | Key::PageDown
                                    | Key::Enter
                                    | Key::Tab
                            ))
                    .then_some((index, *key))
                })
            });
            let Some((index, key)) = next else {
                return;
            };

            // Мышь выбирает строку до клавиши даже при доставке обоих
            // событий в одном кадре. Уже использованные события lookup не
            // могут затем попасть в документ после закрытия всплывающего окна.
            if let Some(popup) = &mut self.completion.popup
                && !popup.options_open
                && let Some(candidate) =
                    ctx.input(|input| popup.click_before_key(&input.events[..index]))
            {
                clicked_candidate = Some(candidate);
                if let Some(row) = popup.matches.iter().position(|&id| id == candidate) {
                    popup.select_row(row);
                }
                ctx.input_mut(|input| {
                    let mut before_key = 0;
                    input.events.retain(|event| {
                        before_key += 1;
                        if before_key > index {
                            return true;
                        }
                        !matches!(event,
                            Event::PointerButton { pos, button: egui::PointerButton::Primary, .. }
                            | Event::PointerMoved(pos) if popup.row_at(*pos).is_some())
                    });
                });
                continue;
            }

            // В одном кадре могут прийти буква, Backspace и затем Enter.
            // Сначала редактируем сам префикс через обычную транзакцию.
            let os = ctx.os();
            let prefix_has_input = ctx.input(|input| {
                super::surface::completion_prefix_has_input(&input.events[..index], os)
            });
            if prefix_has_input {
                let Some((target, true)) = self.presentation.editor_input_target() else {
                    self.completion.close();
                    return;
                };
                if let Some(batch) = super::surface::take_prepaint_prefix(ctx, target, index) {
                    self.apply_editor_batch(ctx, batch);
                    continue;
                }
                // Мышь, IME и смена владельца требуют штатного порядка.
                // Не принимаем устаревшую подсказку в смешанном кадре.
                self.completion.close();
                return;
            }
            // После фильтрации прошлый видимый кандидат мог исчезнуть. Не
            // подменяем явный щелчок другим предложением при подтверждении.
            if matches!(key, Key::Enter | Key::Tab)
                && !options_open
                && clicked_candidate.is_some_and(|candidate| {
                    self.completion
                        .popup
                        .as_ref()
                        .and_then(Popup::selected_index)
                        != Some(candidate)
                })
            {
                self.completion.close();
                return;
            }
            // Tab остаётся обычным вводом при пустом списке. Решение
            // принимается после предыдущих событий, например Backspace.
            if key == Key::Tab
                && !options_open
                && self
                    .completion
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.matches.is_empty())
            {
                return;
            }
            ctx.input_mut(|input| {
                input.events.remove(index);
                if (key == Key::Tab && matches!(input.events.get(index), Some(Event::Text(text)) if text == "\t"))
                    || (options_open && key == Key::Space && matches!(input.events.get(index), Some(Event::Text(text)) if text == " "))
                {
                    input.events.remove(index);
                }
            });
            // begin_pass уже мог назначить направление фокуса по этому
            // Key::Tab/стрелке. Удаления события недостаточно для его отмены.
            ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            if key == Key::Escape {
                if let Some(popup) = &mut self.completion.popup
                    && popup.options_open
                {
                    popup.close_options();
                    return;
                }
                self.completion.close();
                return;
            }
            let Some(popup) = &mut self.completion.popup else {
                return;
            };
            if popup.options_open {
                match key {
                    Key::Enter | Key::Space => {
                        self.completion.sort_by_name = popup.toggle_sort();
                    }
                    Key::Tab => {
                        popup.close_options();
                    }
                    _ => {}
                }
                continue;
            }
            if matches!(
                key,
                Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown
            ) {
                clicked_candidate = None;
            }
            match key {
                Key::ArrowUp => popup.navigate(Navigation::Up),
                Key::ArrowDown => popup.navigate(Navigation::Down),
                Key::PageUp => popup.navigate(Navigation::PageUp),
                Key::PageDown => popup.navigate(Navigation::PageDown),
                Key::Enter | Key::Tab => {
                    let selected = popup.selected;
                    self.accept_completion(ctx, selected, key == Key::Tab);
                    return;
                }
                _ => unreachable!(),
            }
        }
    }

    fn accept_completion(&mut self, ctx: &Context, index: usize, replace_suffix: bool) {
        let target = self.completion.requested.take();
        let popup = self.completion.popup.take();
        if let (Some(target), Some(popup)) = (target, popup)
            && self.presentation.completion_current(&target)
            && let Some(name) = popup
                .matches
                .get(index)
                .and_then(|&i| popup.items.display_name(i))
        {
            let mut text = name.into_owned();
            if popup.items.needs_colon {
                text.push_str(": ");
            }
            // IDEA: Enter вставляет вместо набранного префикса, Tab
            // заменяет и остаток ключа. Разделитель добавляем только если
            // его нет в исходнике, независимо от способа принятия.
            let range = if replace_suffix {
                popup.items.range
            } else {
                popup.items.range.start..target.caret
            };
            let owner = super::surface::widget_id(target.epoch, target.id, target.generation);
            self.apply_editor_batch(ctx, target.edit(range, text));
            super::surface::request_editor_focus(ctx, owner);
        }
    }

    pub(in crate::ui) fn draw_completion(&mut self, ctx: &Context) {
        let Some(target) = self.completion.requested.as_ref() else {
            return;
        };
        if !self.presentation.completion_current(target) {
            self.completion.close();
            return;
        }
        let Some(popup) = &mut self.completion.popup else {
            return;
        };
        let owner = super::surface::widget_id(target.epoch, target.id, target.generation);
        let Some((anchor_owner, anchor)) =
            ctx.data(|data| data.get_temp::<(Id, Rect)>(anchor_id()))
        else {
            self.completion.close();
            return;
        };
        if anchor_owner != owner {
            self.completion.close();
            return;
        }

        let palette = self.palette;
        let font = FontId::monospace(super::typography::Typography::from_context(ctx).font_size());
        let ui_font = FontId::proportional(metrics::BODY_SIZE);
        let screen = ctx.content_rect();
        let inset = metrics::COMPLETION_BODY_INSET;
        let indent = metrics::COMPLETION_TEXT_INSET;
        let hint = self.localization.text(Label::CompletionHint);
        let row = metrics::COMPLETION_ROW_HEIGHT.max(font.size + 4.);
        popup.row_height = row;

        // Явный Ctrl+Space без результатов: в IDEA это небольшая подсказка
        // над кареткой, а не пустой список с фиктивной выбранной строкой.
        if popup.empty_hint {
            let empty = self.localization.text(Label::CompletionEmpty);
            let galley = ctx.fonts_mut(|fonts| {
                fonts.layout_no_wrap(empty.into(), ui_font, color(palette.primary))
            });
            let width = galley.size().x + 24.;
            let x = anchor
                .left()
                .clamp(screen.left(), (screen.right() - width).max(screen.left()));
            let result = egui::Area::new(Id::unique("editor-completion-empty"))
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(pos2(x, (anchor.top() - 42.).max(screen.top())))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(color(palette.popup))
                        .stroke(Stroke::new(1., color(palette.completion_border)))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 12))
                        .show(ui, |ui| {
                            ui.label(empty);
                        });
                });
            popup.rect = Some(result.response.rect);
            return;
        }

        // AWT использует целые advance (8 физических px при 13 px/100%).
        // Подравниваем только расстояние между знаками, не меняя размер букв
        // и не затрагивая типографику самого документа.
        let pixels_per_point = ctx.pixels_per_point();
        let natural_cell = ctx.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
        let cell = (natural_cell * pixels_per_point).round() / pixels_per_point;
        let text_format = |ink| egui::TextFormat {
            extra_letter_spacing: cell - natural_cell,
            ..egui::TextFormat::simple(font.clone(), ink)
        };
        let right_galley = |candidate: &CompletionCandidate| {
            candidate
                .right_text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .map(|text| {
                    let mut job = egui::text::LayoutJob::default();
                    job.append(text, 0., text_format(color(palette.secondary)));
                    ctx.fonts_mut(|fonts| fonts.layout_job(job))
                })
        };
        let text_offset = vec2(-1., 1.) / pixels_per_point;
        let hint_width = ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(hint.into(), ui_font.clone(), color(palette.secondary))
                .size()
                .x
        });
        // Как LookupCellRenderer: ширина растёт по видимым элементам,
        // а не по произвольно длинному имени в конце каталога.
        let first = (popup.scroll_to.unwrap_or(popup.offset) / row).floor() as usize;
        let longest_row = popup
            .matches
            .iter()
            .skip(first.min(popup.matches.len().saturating_sub(1)))
            .take(metrics::COMPLETION_VISIBLE_ROWS + 2)
            .map(|&i| {
                let candidate = &popup.items.candidates[i];
                let detail = right_galley(candidate).map_or(0., |galley| galley.size().x + 12.);
                candidate.name.len() as f32 * cell + detail
            })
            .fold(0., f32::max);
        let preferred = (longest_row + indent + 12. + metrics::COMPLETION_TYPE_INSET + 2.)
            .max(hint_width + 2. * metrics::COMPLETION_FOOTER_INSET + 24.)
            .max(metrics::COMPLETION_MIN_WIDTH);
        popup.width = popup.width.max(preferred);
        let width = popup
            .width
            .min(metrics::COMPLETION_MAX_WIDTH)
            .min(screen.width());
        let rows = (popup.matches.len().max(1) as f32)
            .min(metrics::COMPLETION_VISIBLE_ROWS as f32 + metrics::COMPLETION_PARTIAL_ROW);
        let chrome =
            inset + metrics::COMPLETION_BOTTOM_INSET + metrics::COMPLETION_FOOTER_HEIGHT + 2.;
        let desired_height = rows * row + chrome;
        let space_above = (anchor.top() - screen.top()).max(0.);
        let space_below = (screen.bottom() - anchor.bottom()).max(0.);
        if !popup.above && desired_height > space_below && space_above > space_below {
            popup.above = true;
        }
        let space = if popup.above {
            space_above
        } else {
            space_below
        };
        let list_height = (rows * row).min((space - chrome).max(row));
        popup.visible_rows = (list_height / row).floor().max(1.) as usize;
        popup.viewport_height = Some(list_height);
        let height = list_height + chrome;
        let x = (anchor.left() - indent - 1.)
            .clamp(screen.left(), (screen.right() - width).max(screen.left()));
        let y = if popup.above {
            anchor.top() - height
        } else {
            anchor.bottom()
        };
        let mut accepted = None;
        let mut options_button = None;
        let result = egui::Area::new(Id::unique("editor-key-completion"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(pos2(x, y.max(screen.top())))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(color(palette.completion_background))
                    .stroke(Stroke::new(1., color(palette.completion_border)))
                    .corner_radius(0)
                    .shadow(ui.style().visuals.popup_shadow)
                    .show(ui, |ui| {
                        ui.set_width((width - 2.).max(1.));
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.add_space(inset);
                        let mut scroll = ScrollArea::vertical()
                            .max_height(list_height)
                            .min_scrolled_height(list_height)
                            .auto_shrink([false, false])
                            .animated(false);
                        if let Some(offset) = popup.scroll_to.take() {
                            scroll = scroll.vertical_scroll_offset(offset);
                        }
                        popup.row_hits.clear();
                        let output = scroll.show_island_rows(
                            ui,
                            row,
                            popup.matches.len().max(1),
                            |ui, rows| {
                                for index in rows {
                                    let (rect, response) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), row),
                                        Sense::CLICK,
                                    );
                                    if !popup.matches.is_empty()
                                        && (response.clicked()
                                            || response.is_pointer_button_down_on()
                                                && ctx.input(|input| input.pointer.primary_down()))
                                    {
                                        popup.select_row(index);
                                        super::surface::request_editor_focus(ctx, owner);
                                        if response.clicked() {
                                            let same_row = popup.last_clicked == Some(index);
                                            if same_row
                                                && (response.double_clicked()
                                                    || response.triple_clicked())
                                            {
                                                accepted = Some(index);
                                            }
                                            popup.last_clicked = Some(index);
                                        }
                                    }
                                    // JList IDEA не меняет ни фон, ни выбор при простом hover.
                                    if index == popup.selected {
                                        ui.painter().rect_filled(
                                            rect.shrink2(vec2(inset, 0.)),
                                            metrics::COMPLETION_SELECTION_RADIUS,
                                            color(palette.completion_selection),
                                        );
                                    }
                                    if response.hovered() {
                                        ctx.set_cursor_icon(egui::CursorIcon::Default);
                                    }
                                    if popup.matches.is_empty() {
                                        ui.painter().text(
                                            pos2(rect.left() + indent, rect.center().y),
                                            Align2::LEFT_CENTER,
                                            self.localization.text(Label::CompletionEmpty),
                                            font.clone(),
                                            color(palette.completion_text),
                                        );
                                        continue;
                                    }
                                    let mut hit = rect.intersect(ui.clip_rect());
                                    if popup.matches.len() as f32 * row > list_height {
                                        hit.max.x -= metrics::SCROLLBAR_WIDTH
                                            + metrics::SCROLLBAR_EDGE_INSET;
                                    }
                                    let model_index = popup.matches[index];
                                    popup.row_hits.push((hit, model_index));
                                    let text = &popup
                                        .items
                                        .display_name(model_index)
                                        .expect("matching index belongs to the catalog");
                                    let label = color(palette.completion_text);
                                    let mut job = egui::text::LayoutJob::default();
                                    let mut previous = 0;
                                    for matched in popup.items.matching_fragments(model_index) {
                                        job.append(
                                            &text[previous..matched.start],
                                            0.,
                                            text_format(label),
                                        );
                                        job.append(
                                            &text[matched.clone()],
                                            0.,
                                            text_format(color(palette.completion_match)),
                                        );
                                        previous = matched.end;
                                    }
                                    job.append(&text[previous..], 0., text_format(label));
                                    let galley = ui.painter().layout_job(job);
                                    let painter =
                                        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                                    property_icon(
                                        &painter,
                                        pos2(
                                            rect.left() + metrics::COMPLETION_ICON_CENTER,
                                            rect.center().y - 0.5 / pixels_per_point,
                                        ),
                                        palette,
                                    );
                                    let right = rect.right() - metrics::COMPLETION_TYPE_INSET;
                                    let left = rect.left() + indent;
                                    let detail = right_galley(&popup.items.candidates[model_index]);
                                    // Имя первично: если ширины экрана не хватает, обрезаем
                                    // необязательную подпись, не вытесняя имя или пиктограмму.
                                    let detail_width = detail.as_ref().map_or(0., |detail| {
                                        detail
                                            .size()
                                            .x
                                            .min((right - left - galley.size().x - 12.).max(0.))
                                    });
                                    let right_extent = if detail_width > 0. {
                                        detail_width + 12.
                                    } else {
                                        0.
                                    };
                                    let text_clip = Rect::from_min_max(
                                        pos2(left, rect.top()),
                                        pos2((right - right_extent).max(left), rect.bottom()),
                                    );
                                    let text_pos =
                                        pos2(left, rect.center().y - galley.size().y / 2.)
                                            + text_offset;
                                    painter
                                        .with_clip_rect(text_clip.intersect(painter.clip_rect()))
                                        .galley(text_pos, galley, label);
                                    if let Some(detail) = detail
                                        && detail_width > 0.
                                    {
                                        let detail_clip = Rect::from_min_max(
                                            pos2(right - detail_width, rect.top()),
                                            pos2(right, rect.bottom()),
                                        );
                                        painter
                                            .with_clip_rect(
                                                detail_clip.intersect(painter.clip_rect()),
                                            )
                                            .galley(
                                                Align2::RIGHT_CENTER
                                                    .anchor_size(
                                                        pos2(
                                                            right,
                                                            rect.center().y + text_offset.y,
                                                        ),
                                                        detail.size(),
                                                    )
                                                    .min,
                                                detail,
                                                color(palette.secondary),
                                            );
                                    }
                                }
                            },
                        );
                        popup.offset = output.state.clamped_offset().y;
                        ui.add_space(metrics::COMPLETION_BOTTOM_INSET);
                        let (footer, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), metrics::COMPLETION_FOOTER_HEIGHT),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(footer, 0, color(palette.popup));
                        let button = Rect::from_center_size(
                            pos2(footer.right() - 21., footer.center().y),
                            vec2(20., 20.),
                        );
                        let label_rect =
                            Rect::from_min_max(footer.min, pos2(button.left(), footer.bottom()));
                        ui.painter().with_clip_rect(label_rect).text(
                            pos2(
                                footer.left() + metrics::COMPLETION_FOOTER_INSET,
                                footer.center().y,
                            ) + text_offset,
                            Align2::LEFT_CENTER,
                            hint,
                            ui_font.clone(),
                            color(palette.secondary),
                        );
                        let response = ui.interact(
                            button,
                            ui.make_persistent_id("lookup-options"),
                            Sense::click(),
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                self.localization.text(Label::CompletionOptions),
                            )
                        });
                        if response.hovered() || popup.options_open {
                            ui.painter()
                                .rect_filled(button, 4, color(palette.toolbar_hover));
                        }
                        lookup_more_icon(ui.painter(), button.center(), palette);
                        if response.clicked() {
                            popup.options_open = !popup.options_open;
                            super::surface::request_editor_focus(ctx, owner);
                        }
                        options_button = Some(button);
                    });
            });
        popup.rect = Some(result.response.rect);
        popup.options_rect = None;
        if popup.options_open
            && let Some(button) = options_button
        {
            let option_width = 249.0_f32.min(screen.width());
            let option_height = 30.;
            let menu_x = button.left().clamp(
                screen.left(),
                (screen.right() - option_width).max(screen.left()),
            );
            let menu_y = if button.bottom() + option_height + 2. <= screen.bottom() {
                button.bottom() + 2.
            } else {
                button.top() - option_height - 2.
            };
            let menu = egui::Area::new(Id::unique("editor-completion-options"))
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(pos2(menu_x, menu_y.max(screen.top())))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(color(palette.popup))
                        .stroke(Stroke::new(1., color(palette.completion_border)))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::same(3))
                        .show(ui, |ui| {
                            let (rect, response) = ui.allocate_exact_size(
                                vec2((option_width - 8.).max(1.), 24.),
                                Sense::click(),
                            );
                            ui.painter().rect_filled(rect, 4, color(palette.selection));
                            if popup.sort_by_name {
                                glyph(
                                    ui.painter(),
                                    Icon::Check,
                                    pos2(rect.left() + 12., rect.center().y),
                                    14.,
                                    palette.icon,
                                );
                            }
                            ui.painter().text(
                                pos2(rect.left() + 26., rect.center().y),
                                Align2::LEFT_CENTER,
                                self.localization.text(Label::CompletionSortByName),
                                ui_font,
                                color(palette.primary),
                            );
                            if response.clicked() {
                                self.completion.sort_by_name = popup.toggle_sort();
                                super::surface::request_editor_focus(ctx, owner);
                            }
                        });
                });
            if popup.options_open {
                popup.options_rect = Some(menu.response.rect);
            }
        }

        if let Some(index) = accepted {
            self.accept_completion(ctx, index, false);
        }
    }
}
/// Символ свойства: ключ mapping, не Java-метод и не тип значения YAML.
fn property_icon(painter: &egui::Painter, center: egui::Pos2, palette: &crate::theme::Palette) {
    let ink = color(palette.completion_property);
    let stroke = Stroke::new(1., ink);
    painter.circle(
        center,
        6.5,
        color(palette.completion_property_background),
        stroke,
    );
    let p = |x, y| center + vec2(x, y);
    painter.line_segment([p(-1.75, -2.75), p(-1.75, 4.)], stroke);
    painter.add(egui::Shape::closed_line(
        (0..12)
            .map(|i| {
                let angle = std::f32::consts::TAU * i as f32 / 12.;
                p(0.5 + 2.25 * angle.cos(), -0.25 + 2.4 * angle.sin())
            })
            .collect(),
        stroke,
    ));
}

fn lookup_more_icon(painter: &egui::Painter, center: egui::Pos2, palette: &crate::theme::Palette) {
    for y in [-5., 0., 5.] {
        painter.rect_filled(
            Rect::from_center_size(center + vec2(-1., y), vec2(2., 2.)),
            0,
            color(palette.completion_more),
        );
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use crate::{
        localization::Localization,
        presentation::{Action, CompletionCase},
        project_io::ProjectIo,
        ui::test_support::HeadlessContextExt,
    };
    use msstudio_app::project_io::fixtures::EditingFixture;

    #[test]
    fn completion_popup_keyboard_selection_applies_one_editor_edit() {
        let source = "items:\n  dia\n";
        let mut fixture = EditingFixture::for_file("config.yml", source);
        fixture.state.dispatch(Action::SetCaret(fixture.file, 2, 6));
        let ctx = Context::default();
        let mut studio = Studio::with_state(
            &ctx,
            Localization::russian(),
            false,
            false,
            false,
            fixture.state,
            ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
        );
        let frame = |studio: &mut Studio, events| {
            ctx.run_headless_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1180.0, 760.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| studio.workbench(ui),
            )
            .drop_without_applying_deltas();
        };
        for _ in 0..4 {
            frame(&mut studio, vec![]);
        }
        let (batch, editable) = studio.presentation.editor_input_target().unwrap();
        assert!(editable);
        assert!(
            crate::ui::editor::surface::typing_has_owner(&ctx, &batch),
            "editor claimed input"
        );
        let target = studio.presentation.completion_target_for_test().unwrap();
        studio.completion.requested = Some(target.clone());
        studio.completion.popup = Some(Popup::new(CompletionItems {
            range: target.caret - 3..target.caret,
            needs_colon: true,
            candidates: vec!["diamond".into(), "diamond_block".into(), "stone".into()],
            prefix: "dia".into(),
            case: CompletionCase::Preserve,
        }));
        frame(&mut studio, vec![]);
        assert!(
            studio
                .completion
                .popup
                .as_ref()
                .and_then(|popup| popup.rect)
                .is_some()
        );
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let initial_rect = studio.completion.popup.as_ref().unwrap().rect;
        frame(&mut studio, vec![Event::Text("z".into())]);
        let empty_popup = studio
            .completion
            .popup
            .as_ref()
            .expect("IDEA keeps empty lookup after typing");
        assert!(empty_popup.matches.is_empty());
        assert!(!empty_popup.empty_hint);
        assert_eq!(
            empty_popup.rect.unwrap().width(),
            initial_rect.unwrap().width()
        );
        frame(&mut studio, vec![key(Key::Backspace)]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().matches, [0, 1]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().rect, initial_rect);
        frame(&mut studio, vec![key(Key::ArrowUp)]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 1);
        assert_eq!(studio.completion.popup.as_ref().unwrap().rect, initial_rect);
        frame(&mut studio, vec![key(Key::ArrowDown)]);
        assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 0);
        let rect = initial_rect.unwrap();
        let pointer = pos2(
            rect.right() - 12.,
            rect.top() + metrics::COMPLETION_BODY_INSET + 1. + metrics::COMPLETION_ROW_HEIGHT * 1.5,
        );
        let button = |pressed| Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut studio, vec![Event::PointerMoved(pointer)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().selected,
            0,
            "hover does not select"
        );
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().selected,
            1,
            "single click on the far edge selects the entire row"
        );
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            source,
            "single click never inserts"
        );
        frame(&mut studio, vec![Event::Text("mond_".into())]);
        let popup = studio
            .completion
            .popup
            .as_ref()
            .expect("typing keeps lookup");
        assert_eq!(popup.items.prefix, "diamond_");
        assert_eq!(popup.matches, [1]);
        frame(&mut studio, vec![key(Key::Backspace)]);
        let popup = studio
            .completion
            .popup
            .as_ref()
            .expect("backspace keeps lookup");
        assert_eq!(popup.items.prefix, "diamond");
        assert_eq!(popup.matches, [0, 1]);
        assert_eq!(popup.selected, 1);
        frame(&mut studio, vec![key(Key::ArrowLeft)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().items.prefix,
            "diamon"
        );
        frame(&mut studio, vec![key(Key::ArrowRight)]);
        assert_eq!(
            studio.completion.popup.as_ref().unwrap().items.prefix,
            "diamond"
        );
        // Ввод и принятие в одном кадре: сначала фильтрация, затем Enter.
        frame(&mut studio, vec![Event::Text("_z".into())]);
        assert!(studio.completion.popup.as_ref().unwrap().matches.is_empty());
        let empty_target = studio.presentation.completion_target_for_test().unwrap();
        frame(&mut studio, vec![key(Key::ArrowDown), key(Key::PageUp)]);
        assert!(studio.presentation.completion_current(&empty_target));
        // В одном кадре с Enter пустой список сначала восстанавливается.
        frame(&mut studio, vec![key(Key::Backspace), key(Key::Enter)]);
        assert!(studio.completion.popup.is_none());
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  diamond_block: \n"
        );

        // Новый сеанс: длинный список и колесо не меняют каретку или выбор.
        studio
            .presentation
            .dispatch(Action::SetCaret(fixture.file, 2, 3));
        frame(&mut studio, vec![]);
        let target = studio.presentation.completion_target_for_test().unwrap();
        studio.completion.requested = Some(target.clone());
        studio.completion.popup = Some(Popup::new(CompletionItems {
            range: target.caret..target.caret + "diamond_block".len(),
            needs_colon: false,
            candidates: (0..30).map(|i| format!("item_{i:02}").into()).collect(),
            prefix: String::new(),
            case: CompletionCase::Preserve,
        }));
        frame(&mut studio, vec![]);
        let rect = studio.completion.popup.as_ref().unwrap().rect.unwrap();
        frame(&mut studio, vec![Event::PointerMoved(rect.center())]);
        frame(
            &mut studio,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -96.),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            }],
        );
        let popup = studio.completion.popup.as_ref().unwrap();
        assert!(popup.offset > 0., "wheel scrolls lookup");
        assert_eq!(popup.selected, 0, "wheel never changes selection");
        assert!(studio.presentation.completion_current(&target));
        frame(&mut studio, vec![key(Key::Escape)]);
        assert!(studio.completion.popup.is_none());
        assert!(studio.presentation.completion_current(&target));

        // Двойной клик принимает, одиночный выбор и Escape не меняют файл.
        studio
            .presentation
            .dispatch(Action::SetCaret(fixture.file, 2, 16));
        frame(&mut studio, vec![]);
        let target = studio.presentation.completion_target_for_test().unwrap();
        studio.completion.requested = Some(target.clone());
        studio.completion.popup = Some(Popup::new(CompletionItems {
            range: target.caret - "diamond_block".len()..target.caret,
            needs_colon: false,
            candidates: vec!["stone".into(), "stone_bricks".into()],
            prefix: String::new(),
            case: CompletionCase::Preserve,
        }));
        frame(&mut studio, vec![]);
        let rect = studio.completion.popup.as_ref().unwrap().rect.unwrap();
        let pointer = pos2(
            rect.center().x,
            rect.top() + metrics::COMPLETION_BODY_INSET + 1. + metrics::COMPLETION_ROW_HEIGHT * 0.5,
        );
        let button = |pressed| Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut studio, vec![Event::PointerMoved(pointer)]);
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
        assert!(studio.completion.popup.is_some());
        frame(&mut studio, vec![button(true)]);
        frame(&mut studio, vec![button(false)]);
        assert!(studio.completion.popup.is_none());
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  stone: \n"
        );
    }
    fn seeded_lookup(source: &str, caret: usize, items: CompletionItems) -> (Context, Studio) {
        let mut fixture = EditingFixture::for_file("config.yml", source);
        fixture
            .state
            .dispatch(Action::SetCaret(fixture.file, 2, caret));
        let ctx = Context::default();
        let mut studio = Studio::with_state(
            &ctx,
            Localization::russian(),
            false,
            false,
            false,
            fixture.state,
            ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
        );
        for _ in 0..4 {
            lookup_frame(&ctx, &mut studio, vec![]).drop_without_applying_deltas();
        }
        let target = studio.presentation.completion_target_for_test().unwrap();
        assert_eq!(items.range.start + items.prefix.len(), target.caret);
        studio.completion.requested = Some(target);
        studio.completion.popup = Some(Popup::new(items));
        for _ in 0..4 {
            lookup_frame(&ctx, &mut studio, vec![]).drop_without_applying_deltas();
        }
        let target = studio.completion.requested.as_ref().unwrap();
        let owner = super::super::surface::widget_id(target.epoch, target.id, target.generation);
        assert!(ctx.memory(|memory| memory.has_focus(owner)));
        (ctx, studio)
    }

    fn lookup_frame(ctx: &Context, studio: &mut Studio, events: Vec<Event>) -> egui::FullOutput {
        ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1180., 760.))),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        )
    }

    fn lookup_key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn lookup_pointer(pos: egui::Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn lookup_mixed_right_metadata_uses_only_that_rows_space() {
        let name_without = "first_synthetic_material_identifier";
        let name_with = "other_synthetic_material_identifier";
        let candidates = || vec![name_without.into(), name_with.into()];
        let (ctx, mut studio) = seeded_lookup(
            "items:\n  \n",
            3,
            CompletionItems {
                range: 9..9,
                needs_colon: true,
                candidates: candidates(),
                prefix: String::new(),
                case: CompletionCase::Preserve,
            },
        );
        let base = lookup_frame(&ctx, &mut studio, vec![]);
        let base_width = studio
            .completion
            .popup
            .as_ref()
            .unwrap()
            .rect
            .unwrap()
            .width();
        assert!(!base.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "Material")));
        base.drop_without_applying_deltas();
        let popup = studio.completion.popup.as_mut().unwrap();
        popup.items.candidates[1].right_text = Some("fixture-detail".into());
        let mixed = lookup_frame(&ctx, &mut studio, vec![]);
        let width = studio
            .completion
            .popup
            .as_ref()
            .unwrap()
            .rect
            .unwrap()
            .width();
        assert!(width > base_width, "only the real detail widens the lookup");
        let clip_right = |name| {
            mixed
                .shapes
                .iter()
                .find_map(|entry| match &entry.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => {
                        Some(entry.clip_rect.right())
                    }
                    _ => None,
                })
                .expect("label actually drawn")
        };
        assert!(
            clip_right(name_without) > clip_right(name_with),
            "row without detail uses all available name space"
        );
        assert!(mixed.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "fixture-detail")));
        mixed.drop_without_applying_deltas();
    }

    fn material_items() -> CompletionItems {
        CompletionItems {
            range: 9..15,
            needs_colon: true,
            candidates: vec!["DIAMOND".into(), "DIAMOND_BLOCK".into()],
            prefix: "dia".into(),
            case: CompletionCase::FollowLastAsciiLetter {
                default_lowercase: true,
            },
        }
    }

    #[test]
    fn lookup_case_changes_without_losing_manual_selection_and_tab_replaces_suffix() {
        let (ctx, mut studio) = seeded_lookup("items:\n  diaxyz\n", 6, material_items());
        lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::ArrowDown)])
            .drop_without_applying_deltas();
        let output = lookup_frame(
            &ctx,
            &mut studio,
            vec![lookup_key(Key::Backspace), Event::Text("A".into())],
        );
        assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "DIAMOND_BLOCK")));
        output.drop_without_applying_deltas();
        let popup = studio.completion.popup.as_ref().unwrap();
        assert_eq!(popup.selected, 1);
        assert_eq!(popup.items.prefix, "diA");

        // Регистр определяется префиксом у каретки, а ручной выбор
        // сохраняется при переходе через последнюю заглавную букву.
        let output = lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::ArrowLeft)]);
        assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "diamond_block")));
        output.drop_without_applying_deltas();
        let popup = studio.completion.popup.as_ref().unwrap();
        assert_eq!(popup.items.prefix, "di");
        assert_eq!(popup.selected, 1);
        let output = lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::ArrowRight)]);
        assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "DIAMOND_BLOCK")));
        output.drop_without_applying_deltas();
        let popup = studio.completion.popup.as_ref().unwrap();
        assert_eq!(popup.items.prefix, "diA");
        assert_eq!(popup.selected, 1);
        lookup_frame(
            &ctx,
            &mut studio,
            vec![lookup_key(Key::Tab), Event::Text("\t".into())],
        )
        .drop_without_applying_deltas();
        assert!(studio.completion.popup.is_none());
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  DIAMOND_BLOCK: \n"
        );
        lookup_frame(&ctx, &mut studio, vec![Event::Text("5".into())])
            .drop_without_applying_deltas();
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  DIAMOND_BLOCK: 5\n"
        );
    }

    #[test]
    fn lookup_click_and_tab_in_one_frame_selects_clicked_row_and_keeps_editor_focus() {
        let (ctx, mut studio) = seeded_lookup("items:\n  diaxyz\n", 6, material_items());
        let popup = studio.completion.popup.as_ref().unwrap();
        let row = popup
            .row_hits
            .iter()
            .find(|&&(_, index)| index == 1)
            .unwrap()
            .0;
        let point = row.center();
        lookup_frame(
            &ctx,
            &mut studio,
            vec![
                Event::PointerMoved(point),
                lookup_pointer(point, true),
                lookup_pointer(point, false),
                lookup_key(Key::Tab),
            ],
        )
        .drop_without_applying_deltas();
        assert!(studio.completion.popup.is_none());
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  diamond_block: \n"
        );
        lookup_frame(&ctx, &mut studio, vec![Event::Text("7".into())])
            .drop_without_applying_deltas();
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  diamond_block: 7\n"
        );
        lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::Tab)]).drop_without_applying_deltas();
        let text = studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text;
        assert_ne!(text.as_ref(), "items:\n  diamond_block: 7\n");
        assert!(text.starts_with("items:\n  diamond_block: 7"));
    }

    #[test]
    fn lookup_same_frame_prefix_navigation_and_click_use_the_painted_candidate() {
        let (ctx, mut studio) = seeded_lookup(
            "items:\n  dixyz\n",
            5,
            CompletionItems {
                range: 9..14,
                needs_colon: true,
                candidates: vec!["DIAMOND".into(), "DIAMOND_BLOCK".into(), "DIRT".into()],
                prefix: "di".into(),
                case: CompletionCase::FollowLastAsciiLetter {
                    default_lowercase: true,
                },
            },
        );
        let point = studio
            .completion
            .popup
            .as_ref()
            .unwrap()
            .row_hits
            .iter()
            .find(|&&(_, candidate)| candidate == 2)
            .unwrap()
            .0
            .center();
        lookup_frame(
            &ctx,
            &mut studio,
            vec![
                Event::Text("r".into()),
                lookup_key(Key::ArrowDown),
                Event::PointerMoved(point),
                lookup_pointer(point, true),
                lookup_pointer(point, false),
                lookup_key(Key::Tab),
            ],
        )
        .drop_without_applying_deltas();
        assert!(studio.completion.popup.is_none());
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "items:\n  dirt: \n"
        );
    }

    #[test]
    fn lookup_refilter_reselects_best_only_until_the_user_moves_selection() {
        let mut popup = Popup::new(CompletionItems {
            range: 0..0,
            needs_colon: true,
            prefix: String::new(),
            case: CompletionCase::Preserve,
            candidates: vec!["blackstone".into(), "stone".into()],
        });
        assert_eq!(popup.selected_index(), Some(0));
        popup.items.prefix = "stone".into();
        popup.refilter();
        assert_eq!(popup.selected_index(), Some(1));
        assert!(popup.toggle_sort());
        assert_eq!(popup.matches, [0, 1]);
        assert_eq!(popup.selected_index(), Some(1));
        popup.navigate(Navigation::Down);
        assert_eq!(popup.selected_index(), Some(0));
        popup.items.prefix = "ston".into();
        popup.refilter();
        assert_eq!(popup.selected_index(), Some(0));
    }

    #[test]
    fn lookup_page_counts_a_partially_visible_row() {
        let mut popup = Popup::new(CompletionItems {
            range: 0..0,
            needs_colon: true,
            prefix: String::new(),
            case: CompletionCase::Preserve,
            candidates: (0..30).map(|i| format!("item_{i:02}").into()).collect(),
        });
        popup.viewport_height = Some(276.);
        popup.navigate(Navigation::PageDown);
        assert_eq!((popup.selected, popup.scroll_to), (11, Some(264.)));
        popup.navigate(Navigation::PageUp);
        assert_eq!((popup.selected, popup.scroll_to), (0, Some(0.)));
    }

    #[test]
    fn lookup_navigation_preserves_viewport_and_wraps_with_two_row_padding() {
        let mut popup = Popup::new(CompletionItems {
            range: 0..0,
            needs_colon: true,
            prefix: String::new(),
            case: CompletionCase::Preserve,
            candidates: (0..30).map(|i| format!("item_{i:02}").into()).collect(),
        });
        popup.visible_rows = 5;
        popup.row_height = 24.;
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (1, Some(0.)));
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (3, Some(24.)));
        popup.navigate(Navigation::Up);
        assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
        popup.navigate(Navigation::PageDown);
        assert_eq!((popup.selected, popup.scroll_to), (6, Some(96.)));
        popup.navigate(Navigation::PageUp);
        assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
        popup.selected = 0;
        popup.navigate(Navigation::Up);
        assert_eq!((popup.selected, popup.scroll_to), (29, Some(600.)));
        popup.navigate(Navigation::Down);
        assert_eq!((popup.selected, popup.scroll_to), (0, Some(0.)));
    }
}
