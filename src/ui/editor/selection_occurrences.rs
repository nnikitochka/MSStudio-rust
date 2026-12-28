use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::{Context, Id};

use msstudio::editor_engine::{Revision, Selection};

use crate::{presentation::EditorDocument, workspace::TextSource};

use super::find;

const INLINE_FILE_BYTES: usize = 16 * 1024;
const INLINE_QUERY_BYTES: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
struct SelectionKey {
    owner: Id,
    revision: Revision,
    range: Selection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    selection: SelectionKey,
    options: find::Options,
}

struct Pending {
    key: Key,
    cancel: Arc<AtomicBool>,
    result: Receiver<Option<Vec<Range<usize>>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

#[derive(Default)]
struct State {
    pending: Option<Pending>,
    finished: Option<(Key, Arc<[Range<usize>]>)>,
    suppressed: Option<SelectionKey>,
}

type Shared = Arc<Mutex<State>>;

fn state(ctx: &Context, create: bool) -> Option<Shared> {
    let id = Id::unique("editor-selection-occurrences");
    ctx.data_mut(|data| {
        if create {
            Some(data.get_temp_mut_or_default::<Shared>(id).clone())
        } else {
            data.get_temp(id)
        }
    })
}

/// Не держим результаты закрытых вкладок. Отменённый поток должен
/// сначала отпустить снимок, только потом запускаем новый.
pub(super) fn retain(ctx: &Context, owner: Option<Id>) {
    if let Some(state) = state(ctx, false) {
        let mut state = state.lock().unwrap();
        if let Some(pending) = &state.pending
            && Some(pending.key.selection.owner) != owner
        {
            pending.cancel.store(true, Relaxed);
        }
        if state
            .finished
            .as_ref()
            .is_some_and(|(key, _)| Some(key.selection.owner) != owner)
        {
            state.finished = None;
        }
        if state.suppressed.is_some_and(|key| Some(key.owner) != owner) {
            state.suppressed = None;
        }
    }
}

pub(super) struct Matches {
    pub(super) key: Key,
    pub(super) ranges: Arc<[Range<usize>]>,
}

pub(super) fn prepare(
    ctx: &Context,
    active: &EditorDocument,
    owner: Id,
    enabled: bool,
    search: &find::EditorFind,
) -> Option<Matches> {
    let buffer = active.editor_buffer.as_ref()?;
    let range = buffer.primary.range();
    let selection = |range: Range<usize>| SelectionKey {
        owner,
        revision: buffer.revision,
        range: Selection {
            anchor: range.start,
            head: range.end,
        },
    };
    let closing = search
        .select_jump
        .then(|| search.jump.clone())
        .flatten()
        .map(selection);
    let eligible = enabled
        && !search.open
        && closing.is_none()
        && buffer.caret_count == 1
        && !range.is_empty()
        && active.document.line_index(range.start) == active.document.line_index(range.end);
    let state = state(ctx, eligible || closing.is_some())?;
    let mut state = state.lock().unwrap();
    let selected = selection(range);
    if let Some(closing) = closing {
        state.suppressed = Some(closing);
    } else if state.suppressed.is_some_and(|old| old != selected) {
        state.suppressed = None;
    }
    let key = (eligible && state.suppressed != Some(selected)).then(|| Key {
        selection: selected,
        options: find::occurrence_options(ctx, active.epoch),
    });
    let text = &active.document.text;
    if let Some(pending) = &state.pending {
        let old_key = pending.key;
        let cancelled = pending.cancel.load(Relaxed);
        if key != Some(old_key) {
            pending.cancel.store(true, Relaxed);
        }
        match pending.result.try_recv() {
            Ok(result) => {
                if key == Some(old_key) && !cancelled {
                    state.finished = Some((old_key, result.unwrap_or_default().into()));
                }
                state.pending = None;
            }
            Err(TryRecvError::Disconnected) => state.pending = None,
            Err(TryRecvError::Empty) => (),
        }
    }

    if state
        .finished
        .as_ref()
        .is_some_and(|(old, _)| key != Some(*old))
    {
        state.finished = None;
    }
    let key = key?;
    if let Some((_, ranges)) = &state.finished {
        return (!ranges.is_empty()).then(|| Matches {
            key,
            ranges: ranges.clone(),
        });
    }
    if state.pending.is_some() {
        return None;
    }
    let range = selected.range.range();
    if text.len() <= INLINE_FILE_BYTES && range.len() <= INLINE_QUERY_BYTES {
        let ranges: Arc<[_]> =
            find::Matches::selection_occurrences(text, range, key.options, || false)
                .unwrap_or_default()
                .into();
        state.finished = Some((key, ranges.clone()));
        return (!ranges.is_empty()).then_some(Matches { key, ranges });
    }
    state.pending = start(ctx, text.clone(), key);
    None
}

fn start(ctx: &Context, text: TextSource, key: Key) -> Option<Pending> {
    let (send, result) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("editor-selection-occurrences".to_owned())
        .spawn(move || {
            let ranges = find::Matches::selection_occurrences(
                &text,
                key.selection.range.range(),
                key.options,
                || worker_cancel.load(Relaxed),
            );
            drop(text);
            if send.send(ranges).is_ok() {
                ctx.request_repaint();
            }
        })
        .ok()?;
    Some(Pending {
        key,
        cancel,
        result,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::editor::test_fixture;

    #[test]
    fn selection_occurrences_drop_completed_stale_work_before_new_selection() {
        let context = Context::default();
        let (mut workspace, mut document) =
            test_fixture::editor("alpha alpha beta beta", "readme.txt", true);
        let owner = Id::unique("selection-occurrence-stale-fixture");
        let revision = document.editor_buffer.as_ref().unwrap().revision;
        let old = Key {
            selection: SelectionKey {
                owner,
                revision,
                range: Selection { anchor: 0, head: 5 },
            },
            options: find::Options::default(),
        };
        let (send, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        state(&context, true).unwrap().lock().unwrap().pending = Some(Pending {
            key: old,
            cancel: cancel.clone(),
            result,
        });
        test_fixture::select(
            &mut workspace,
            &mut document,
            Selection {
                anchor: 12,
                head: 16,
            },
        );
        let find = find::EditorFind::default();
        assert!(prepare(&context, &document, owner, true, &find).is_none());
        assert!(cancel.load(Relaxed));
        send.send(Some(std::iter::once(6..11).collect())).unwrap();
        let fresh = prepare(&context, &document, owner, true, &find).unwrap();
        assert_eq!(fresh.ranges.as_ref(), std::slice::from_ref(&(17..21)));
        document.editor_buffer.as_mut().unwrap().caret_count = 2;
        assert!(prepare(&context, &document, owner, true, &find).is_none());
    }
}
