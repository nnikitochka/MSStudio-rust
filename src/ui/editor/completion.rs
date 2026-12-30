//! Меню контекстных подсказок. Редактор остаётся владельцем ввода и документа.
use eframe::egui::{
    self, Align2, Context, Event, FontId, Frame, Id, Key, Modifiers, Rect, ScrollArea, Sense,
    Stroke, pos2, vec2,
};
use msstudio::keymap::ActionId;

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
        keymap,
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
    automatic: bool,
    queued_automatic: bool,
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
        self.automatic = false;
        self.queued_automatic = false;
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
        if self.anchor_start(owner).is_none()
            || self.automatic
                && self
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.matches.is_empty())
        {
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
            EditorInput::Type(text) => popup.items.accepts_typing(text),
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

    /// Новый lookup запрашиваем только после принятого ввода HOCON. Если
    /// предыдущий запрос ещё работает, его результат не публикуется для
    /// другой ревизии; хранится только один актуальный адресат.
    pub(in crate::ui) fn automatic_completion_after_edit(&mut self) {
        if self.completion.popup.is_some() {
            return;
        }
        if self.project_io.completion_pending() {
            let Some(target) = self.presentation.automatic_completion_target() else {
                return;
            };
            self.completion.requested = Some(target);
            self.completion.automatic = true;
            self.completion.queued_automatic = true;
        } else if let Some(request) = self.presentation.automatic_completion_request() {
            self.completion.requested = Some(request.target.clone());
            self.completion.automatic = true;
            self.completion.queued_automatic = false;
            self.project_io
                .submit_key_completion(&self.io_host, request);
        }
    }

    pub(in crate::ui) fn poll_completion(&mut self, ctx: &Context) {
        let Some((target, outcome)) = self.project_io.take_key_completion() else {
            return;
        };
        if std::mem::take(&mut self.completion.queued_automatic) {
            if self
                .completion
                .requested
                .as_ref()
                .is_some_and(|target| self.presentation.completion_current(target))
            {
                self.automatic_completion_after_edit();
            } else {
                self.completion.close();
            }
            return;
        }
        if self.completion.requested.as_ref() != Some(&target)
            || !self.presentation.completion_current(&target)
        {
            return;
        }
        let outcome = match outcome {
            CompletionOutcome::Catalog { pin, result } => {
                let target = target.with_catalog_pin(pin);
                if !self.presentation.completion_current(&target) {
                    self.completion.close();
                    return;
                }
                self.completion.requested = Some(target);
                match result {
                    Ok(items) => CompletionOutcome::Ready(items),
                    Err(error) => CompletionOutcome::Unavailable(error),
                }
            }
            other => other,
        };
        match outcome {
            CompletionOutcome::Catalog { .. } => unreachable!(),
            CompletionOutcome::NoContext => self.completion.close(),
            CompletionOutcome::Unavailable(detail) => {
                self.completion.close();
                self.presentation
                    .notify_error(NotificationSource::Extensions, detail);
            }
            CompletionOutcome::Ready(items) => {
                let mut popup = Popup::new(items);
                if self.completion.automatic {
                    // При любом префиксе сохраняем тот же локальный список
                    // до выхода из сегмента; ноль совпадений ничего не рисует.
                    popup.empty_hint = false;
                }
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
        let bindings = keymap::active(ctx);
        let trigger = ctx.input_mut(|input| bindings.consume(ActionId::Complete, input));
        if trigger
            && (self.completion.popup.is_none()
                || self.completion.automatic
                    && self
                        .completion
                        .popup
                        .as_ref()
                        .is_some_and(|popup| popup.matches.is_empty()))
            && !self.project_io.completion_pending()
        {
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
            let list_open = self.completion.popup.as_ref().is_some_and(|popup| {
                !popup.empty_hint && !(self.completion.automatic && popup.matches.is_empty())
            });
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
            let bindings = keymap::active(ctx);
            let prefix_has_input = ctx.input(|input| {
                super::surface::completion_prefix_has_input(&input.events[..index], &bindings)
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
            && let Some((range, text)) = popup
                .matches
                .get(index)
                .and_then(|&i| popup.items.replacement(i, target.caret, replace_suffix))
        {
            let owner = super::surface::widget_id(target.epoch, target.id, target.generation);
            self.apply_editor_batch(ctx, target.edit(range, text));
            super::surface::request_editor_focus(ctx, owner);
        }
    }
}

mod paint;

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests;
