//! Семантический Show Usages. Состояние окна запоминает номер снимка,
//! а не удерживает дерево анализатора или копию исходных файлов.
use std::sync::Arc;

use crate::{
    localization::{Key as Label, Localization},
    presentation::{Action, EditorDocument},
    ui::Studio,
    workspace::{FileId, HoconUsageDeclaration, HoconUsageLenses, HoconUsageSite},
};
use eframe::egui::{self, Context, Event, Id, Key, Popup, Pos2, Rect, Ui};

mod table;
#[cfg(test)]
mod tests;

pub(super) fn label(language: Localization, count: usize) -> String {
    let key = if count == 0 {
        Label::CodeVisionNone
    } else if (11..=14).contains(&(count % 100)) {
        Label::CodeVisionMany
    } else {
        match count % 10 {
            1 => Label::CodeVisionOne,
            2..=4 => Label::CodeVisionFew,
            _ => Label::CodeVisionMany,
        }
    };
    language.text(key).replace("{count}", &count.to_string())
}

pub(super) fn partial_label(language: Localization, count: usize) -> String {
    language
        .text(Label::CodeVisionAtLeast)
        .replace("{label}", &label(language, count))
}

fn slot() -> Id {
    Id::unique("hocon-show-usages")
}
fn popup_id(owner: Id) -> Id {
    owner.with("hocon-show-usages-popup")
}

#[derive(Clone)]
struct Table {
    owner: Id,
    stamp: u64,
    declaration: usize,
    anchor: Pos2,
    rect: Option<Rect>,
    /// Один индекс на сочетание (файл, строка), callback получает оригинальный index.
    rows: Arc<[usize]>,
    selected: usize,
    offset: f32,
    follow: bool,
    query: String,
    current_file: bool,
    scope_open: bool,
    preview: bool,
}

#[derive(Clone)]
struct Hint {
    file: FileId,
    target: Option<usize>,
    message: Label,
    count: usize,
    anchor: Option<Pos2>,
    origin: Option<(Id, u64)>,
    frame: u64,
    scroll: Option<[u32; 2]>,
    initialized: bool,
}

fn hint_id() -> Id {
    slot().with("hint")
}

pub(in crate::ui) fn navigated(ctx: &Context, (file, byte, count): (FileId, usize, usize)) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        d.insert_temp(
            hint_id(),
            Hint {
                file,
                target: Some(byte),
                message: if count == 1 {
                    Label::CodeVisionOnlyUsage
                } else {
                    Label::CodeVisionSameLine
                },
                count,
                anchor: None,
                origin: None,
                frame,
                scroll: None,
                initialized: false,
            },
        )
    });
}

fn rows(sites: &[HoconUsageSite], file: Option<&std::path::Path>) -> Arc<[usize]> {
    let mut ids: Vec<_> = (0..sites.len())
        .filter(|&i| file.is_none_or(|p| sites[i].path.as_ref() == p))
        .collect();
    ids.sort_unstable_by(|&a, &b| {
        let (a, b) = (&sites[a], &sites[b]);
        (&a.path, a.line, a.column, a.range.start).cmp(&(&b.path, b.line, b.column, b.range.start))
    });
    ids.dedup_by(|a, b| sites[*a].line == sites[*b].line && sites[*a].path == sites[*b].path);
    ids.into()
}

fn navigate(active: &EditorDocument, stamp: u64, declaration: usize, usage: usize) -> Action {
    Action::OpenHoconUsage {
        file: active.id,
        snapshot: stamp,
        declaration,
        usage,
    }
}

pub(super) fn activate(
    ui: &Ui,
    owner: Id,
    active: &EditorDocument,
    declaration: usize,
    anchor: Pos2,
    actions: &mut Vec<Action>,
) {
    let Some(snap) = active.document.hocon_usage_lenses() else {
        return;
    };
    let Some(def) = snap.declarations.get(declaration) else {
        return;
    };
    let ctx = ui.ctx();
    close(ctx);
    ctx.data_mut(|d| d.remove::<Hint>(hint_id()));
    let rows = rows(&def.usages, None);
    if rows.is_empty() {
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| {
            d.insert_temp(
                hint_id(),
                Hint {
                    file: active.id,
                    target: None,
                    message: if snap.complete && def.complete {
                        Label::CodeVisionNotFound
                    } else {
                        Label::CodeVisionIncomplete
                    },
                    count: 0,
                    anchor: Some(anchor),
                    origin: Some((owner, snap.stamp)),
                    frame,
                    scroll: active.scroll,
                    initialized: true,
                },
            )
        });
    } else if snap.complete && def.complete && rows.len() == 1 {
        actions.push(navigate(active, snap.stamp, declaration, rows[0]));
    } else {
        let preview = ctx
            .data(|d| d.get_temp::<bool>(slot().with("preview")))
            .unwrap_or_default();
        Popup::open_id(ctx, popup_id(owner));
        ctx.data_mut(|d| {
            d.insert_temp(
                slot(),
                Table {
                    owner,
                    stamp: snap.stamp,
                    declaration,
                    anchor,
                    rect: None,
                    rows,
                    selected: 0,
                    offset: 0.,
                    follow: true,
                    query: String::new(),
                    current_file: false,
                    scope_open: false,
                    preview,
                },
            )
        });
    }
    ctx.request_repaint();
}

fn close(ctx: &Context) {
    let current = ctx.data_mut(|d| {
        let result = d.get_temp::<Table>(slot());
        d.remove::<Table>(slot());
        result
    });
    if let Some(table) = current {
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| d.insert_temp(slot().with("last-close"), (table.owner, frame)));
        Popup::close_id(ctx, popup_id(table.owner));
        ctx.request_repaint();
    }
}

pub(super) fn retain(ctx: &Context, owner: Option<Id>) {
    if ctx
        .data(|d| d.get_temp::<Table>(slot()))
        .is_some_and(|t| Some(t.owner) != owner || !Popup::is_id_open(ctx, popup_id(t.owner)))
    {
        close(ctx);
    }
    if owner.is_none() {
        ctx.data_mut(|d| d.remove::<Hint>(hint_id()));
    }
}
pub(super) fn owns(ctx: &Context, owner: Id) -> bool {
    let frame = ctx.cumulative_frame_nr();
    Popup::is_id_open(ctx, popup_id(owner))
        || ctx.data(|d| d.get_temp::<(Id, u64)>(slot().with("last-close"))) == Some((owner, frame))
}

pub(super) fn bounds(ctx: &Context, owner: Id) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Table>(slot()))
        .filter(|t| t.owner == owner)
        .and_then(|t| t.rect)
}

fn hint(studio: &Studio, ui: &Ui, owner: Id, active: &EditorDocument, caret: Option<Pos2>) {
    let ctx = ui.ctx();
    let Some(mut hint) = ctx.data(|d| d.get_temp::<Hint>(hint_id())) else {
        return;
    };
    let invalid = hint.file != active.id
        || !ui.is_enabled()
        || hint.origin.is_some_and(|(source, stamp)| {
            source != owner
                || active
                    .document
                    .hocon_usage_lenses()
                    .is_none_or(|lens| lens.stamp != stamp)
        })
        || hint.target.is_some_and(|target| {
            active
                .editor_buffer
                .as_ref()
                .is_none_or(|e| e.displayed_caret != target)
        });
    let frame = ctx.cumulative_frame_nr();
    let dismiss = ctx.input(|i| {
        !i.focused
            || (frame != hint.frame
                && i.events.iter().any(|e| {
                    matches!(
                        e,
                        Event::PointerButton { pressed: true, .. }
                            | Event::Key { pressed: true, .. }
                            | Event::MouseWheel { .. }
                            | Event::Text(_)
                            | Event::Paste(_)
                            | Event::Ime(_)
                    )
                }))
    });
    if invalid
        || dismiss
        || (hint.initialized && hint.scroll != active.scroll && !active.reveal_caret)
    {
        ctx.data_mut(|d| d.remove::<Hint>(hint_id()));
        return;
    }
    if let Some(anchor) = caret.or(hint.anchor) {
        let text = studio
            .localization
            .text(hint.message)
            .replace("{count}", &hint.count.to_string());
        crate::ui::widgets::editor_hint(
            ctx,
            owner.with("usage-hint"),
            anchor,
            &text,
            studio.palette,
        );
        if !hint.initialized {
            hint.initialized = true;
            hint.scroll = active.scroll;
            ctx.data_mut(|d| d.insert_temp(hint_id(), hint));
        }
    }
}

pub(super) fn render(
    studio: &Studio,
    ui: &mut Ui,
    owner: Id,
    active: &EditorDocument,
    actions: &mut Vec<Action>,
    caret: Option<Pos2>,
) {
    hint(studio, ui, owner, active, caret);
    let ctx = ui.ctx().clone();
    let Some(mut state) = ctx.data(|d| d.get_temp::<Table>(slot())) else {
        return;
    };
    let Some(snap) = active
        .document
        .hocon_usage_lenses()
        .filter(|s| s.stamp == state.stamp)
    else {
        close(&ctx);
        return;
    };
    let Some(def) = snap.declarations.get(state.declaration) else {
        close(&ctx);
        return;
    };
    if state.owner != owner
        || !ui.is_enabled()
        || !Popup::is_id_open(&ctx, popup_id(owner))
        || !crate::ui::action_popup::window_focused(&ctx)
    {
        close(&ctx);
        return;
    }
    let before = state.visual_position();
    let (intent, keyboard_used, search_changed) = if state.scope_open {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            state.scope_open = false;
        }
        (Intent::None, false, false)
    } else {
        state.keyboard(&ctx, def)
    };
    let accepted = if matches!(intent, Intent::Close | Intent::Choose) {
        matches!(intent, Intent::Choose)
            .then(|| state.rows.get(state.selected).copied())
            .flatten()
    } else {
        table::show(studio, ui, active, snap, def, &mut state, keyboard_used)
    };
    if let Some(index) = accepted {
        actions.push(navigate(active, state.stamp, state.declaration, index));
    }
    if accepted.is_some() || !matches!(intent, Intent::None) {
        close(&ctx);
        super::surface::request_editor_focus(&ctx, owner);
    } else if !Popup::is_id_open(&ctx, popup_id(owner)) {
        // Не возвращаем фокус принудительно: внешний щелчок мог попасть в другое поле.
        close(&ctx);
    } else {
        // Нативный композитор может отложить показ кадра, а состояние уже
        // изменено. Планируем следующий кадр лишь при визуальном изменении,
        // не поддерживаем окно в состоянии непрерывной перерисовки.
        if before != state.visual_position() || search_changed {
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(slot(), state));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Intent {
    None,
    Close,
    Choose,
}
impl Table {
    fn visual_position(&self) -> (usize, f32, Pos2, bool, bool, bool) {
        (
            self.selected,
            self.offset,
            self.anchor,
            self.preview,
            self.current_file,
            self.scope_open,
        )
    }

    fn seek(&mut self, def: &HoconUsageDeclaration, forward: bool, include_current: bool) {
        let len = self.rows.len();
        if len == 0 {
            return;
        }
        let query = self.query.to_lowercase();
        let delta = usize::from(!include_current);
        for step in delta..len + delta {
            let at = if forward {
                (self.selected + step) % len
            } else {
                (self.selected + len - step % len) % len
            };
            let site = &def.usages[self.rows[at]];
            if query.is_empty()
                || site.preview.to_lowercase().contains(&query)
                || site.path.to_string_lossy().to_lowercase().contains(&query)
                || (site.line + 1).to_string().contains(&query)
            {
                self.selected = at;
                self.follow = true;
                break;
            }
        }
    }

    fn keyboard(&mut self, ctx: &Context, def: &HoconUsageDeclaration) -> (Intent, bool, bool) {
        let mut intent = Intent::None;
        let mut handled = false;
        let mut query_changed = false;
        ctx.input_mut(|input| {
            input.events.retain(|e| {
                match e {
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.any() => match key {
                        Key::Escape => {
                            if self.query.is_empty() {
                                intent = Intent::Close
                            } else {
                                self.query.clear();
                                query_changed = true;
                            }
                        }
                        Key::Enter => intent = Intent::Choose,
                        Key::ArrowUp => self.seek(def, false, false),
                        Key::ArrowDown => self.seek(def, true, false),
                        Key::Home => {
                            self.selected = 0;
                            self.follow = true;
                        }
                        Key::End => {
                            self.selected = self.rows.len().saturating_sub(1);
                            self.follow = true;
                        }
                        Key::PageUp | Key::PageDown => {
                            let page = self.rect.map_or(5, |r| {
                                ((r.height() - table::CHROME) / table::ROW).floor().max(1.) as usize
                            });
                            self.selected = if *key == Key::PageUp {
                                self.selected.saturating_sub(page)
                            } else {
                                self.selected
                                    .saturating_add(page)
                                    .min(self.rows.len().saturating_sub(1))
                            };
                            self.follow = true;
                        }
                        Key::Backspace => {
                            query_changed |= self.query.pop().is_some();
                            self.seek(def, true, true);
                        }
                        _ => return false,
                    },
                    Event::Text(text) | Event::Paste(text) => {
                        let length = self.query.len();
                        self.query.extend(
                            text.chars()
                                .filter(|c| !c.is_control())
                                .take(128usize.saturating_sub(self.query.chars().count())),
                        );
                        query_changed |= self.query.len() != length;
                        self.seek(def, true, true);
                    }
                    _ => return true,
                }
                handled = true;
                false
            })
        });
        if handled {
            // begin_pass мог уже назначить egui переход фокуса по стрелке.
            // Владелец клавиши — таблица, поэтому не передаём его соседям.
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        (intent, handled, query_changed)
    }
}
