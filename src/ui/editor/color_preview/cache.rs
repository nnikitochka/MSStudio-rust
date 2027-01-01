//! Кэш только отрисованных строк: один активный и несколько недавних снимков.
use super::{Batch, ListKey, ListSummary, LongList, MAX_BITMAP_BYTES, MAX_ROWS, Row, owner};
use crate::{
    presentation::EditorDocument,
    workspace::{SyntaxFormat, TextSource},
};
use eframe::egui::Id;
use msstudio::editor_engine::Revision;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

// Запас для возврата на соседние вкладки, а не для каждого открытого файла.
const MAX_RECENT: usize = 2;
const MAX_INACTIVE_CPU_BYTES: usize = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    owner: Id,
    revision: Revision,
    format: SyntaxFormat,
}

impl Stamp {
    fn current(doc: &EditorDocument, owner: Id, format: SyntaxFormat) -> Option<Self> {
        let TextSource::Buffer(source) = &doc.document.text else {
            return None;
        };
        let revision = doc.editor_buffer.as_ref()?.revision;
        (doc.document.analysis().is_some() && source.revision() == revision).then_some(Self {
            owner,
            revision,
            format,
        })
    }
}

struct Entry {
    row: Arc<Row>,
    confirmed: bool,
}

type Rows = BTreeMap<usize, Entry>;

struct Active {
    owner: Id,
    format: SyntaxFormat,
    source: TextSource,
    stamp: Option<Stamp>,
    rows_generation: u64,
    rows: Rows,
    center: usize,
    seen_frame: u64,
    first_ready_frame: Option<u64>,
    focused: bool,
    summaries: BTreeMap<u32, SummaryEntry>,
}

struct SummaryEntry {
    end: usize,
    summary: Option<ListSummary>,
}

struct Recent {
    stamp: Stamp,
    rows: Rows,
    center: usize,
}

pub(super) struct Cache {
    generation: u64,
    pub(super) extent_epoch: u64,
    active: Option<Active>,
    recent: VecDeque<Recent>,
}

#[derive(Default)]
struct Cost {
    rows: usize,
    bitmap: usize,
    inactive_cpu: usize,
}

impl Cost {
    fn change(&mut self, entry: &Entry, inactive: bool, add: bool) {
        let update = |total: &mut usize, bytes| {
            if add {
                *total += bytes;
            } else {
                *total -= bytes;
            }
        };
        update(&mut self.rows, 1);
        update(&mut self.bitmap, entry.row.bitmap_bytes());
        if inactive {
            update(
                &mut self.inactive_cpu,
                entry.row.retained_cpu_bytes() + std::mem::size_of::<(usize, Entry)>(),
            );
        }
    }
}

impl Cache {
    pub(super) fn new(generation: u64) -> Self {
        Self {
            generation,
            extent_epoch: 0,
            active: None,
            recent: VecDeque::new(),
        }
    }

    pub(super) fn begin(
        &mut self,
        generation: u64,
        doc: &EditorDocument,
        format: SyntaxFormat,
        frame: u64,
        focused: bool,
    ) {
        self.advance_generation(generation);
        let owner = owner(doc);
        let stamp = Stamp::current(doc, owner, format);
        if let Some(active) = &mut self.active
            && active.owner == owner
            && active.format == format
        {
            if !active.source.same_identity(&doc.document.text) {
                if let (TextSource::Buffer(before), TextSource::Buffer(after)) =
                    (&active.source, &doc.document.text)
                {
                    // Сводка остаётся визуально допустимой после правки другой
                    // строки, только если байты списка и его номера строк прежние.
                    active.summaries.retain(|&start, entry| {
                        let start = start as usize;
                        before.line_at(start) == after.line_at(start)
                            && active
                                .source
                                .get(start..entry.end)
                                .zip(doc.document.text.get(start..entry.end))
                                .is_some_and(|(old, new)| old == new)
                    });
                } else {
                    active.summaries.clear();
                }
                // Перенос в рамках одной вкладки только визуальный, до нового анализа.
                active.rows.retain(|&line, entry| {
                    entry.confirmed = false;
                    if line >= doc.document.line_count() {
                        return false;
                    }
                    if entry.row.values.is_empty() && entry.row.list.is_some() {
                        // У обычного элемента храним только роль и границы,
                        // а неизменность проверяем по прежнему общему снимку.
                        let TextSource::Buffer(before) = &active.source else {
                            return false;
                        };
                        before
                            .line_range(line)
                            .is_some_and(|range| doc.document.line(line) == &active.source[range])
                    } else {
                        doc.document.line(line) == entry.row.raw
                    }
                });
                active.source = doc.document.text.clone();
            }
            active.stamp = stamp;
            active.seen_frame = frame;
            active.focused = focused;
            return;
        }
        // Поднимаем целевой снимок до вытеснения: он не является старым кэшем
        // даже на кадре, в котором другая вкладка отдаёт свои строки в запас.
        let restored = self
            .recent
            .iter()
            .position(|entry| entry.stamp.owner == owner)
            .and_then(|index| self.recent.remove(index))
            .filter(|entry| Some(entry.stamp) == stamp);
        let (rows, center) =
            restored.map_or_else(|| (Rows::new(), 0), |entry| (entry.rows, entry.center));
        self.park();
        self.active = Some(Active {
            owner,
            format,
            source: doc.document.text.clone(),
            stamp,
            rows_generation: generation,
            rows,
            center,
            seen_frame: frame,
            first_ready_frame: None,
            focused,
            summaries: BTreeMap::new(),
        });
        self.trim(None);
    }

    pub(super) fn advance_generation(&mut self, generation: u64) {
        if self.generation != generation {
            self.generation = generation;
            self.recent.clear();
        }
    }

    // Уже показанные строки текущего документа остаются до новой
    // публикации. Из другого поколения нельзя брать готовность строк
    // или переносить их в кэш соседних вкладок.
    pub(super) fn commit_generation(&mut self) {
        if let Some(active) = &mut self.active
            && active.rows_generation != self.generation
        {
            active.rows.clear();
            active.summaries.clear();
            active.rows_generation = self.generation;
        }
    }

    fn park(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        let Some(stamp) = active
            .stamp
            .filter(|_| active.rows_generation == self.generation)
        else {
            return;
        };
        // Не держим снимок файла, синтаксический анализ или неподтверждённую
        // геометрию, которые могли относиться к другой ревизии.
        active.rows.retain(|_, entry| entry.confirmed);
        if !active.rows.is_empty() {
            self.recent.retain(|entry| entry.stamp.owner != stamp.owner);
            self.recent.push_back(Recent {
                stamp,
                rows: active.rows,
                center: active.center,
            });
            if self.recent.len() > MAX_RECENT {
                self.recent.pop_front();
            }
        }
    }

    pub(super) fn release_unseen(&mut self, frame: u64) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.seen_frame != frame)
        {
            self.park();
            self.trim(None);
        }
    }

    pub(super) fn release(&mut self, owner: Id) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.owner == owner)
        {
            self.active = None;
        }
        self.recent.retain(|entry| entry.stamp.owner != owner);
    }

    pub(super) fn accepts(&self, generation: u64, owner: Id, doc: &super::PreviewText) -> bool {
        generation == self.generation
            && self.active.as_ref().is_some_and(|active| {
                active.owner == owner
                    && Some(active.format) == doc.syntax_format()
                    && active.source.same_identity(&doc.text)
            })
    }

    pub(super) fn opening(&self, frame: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.first_ready_frame.is_none_or(|ready| ready == frame))
    }

    pub(super) fn painted_before(&self, generation: u64, owner: Id, frame: u64) -> bool {
        generation == self.generation
            && self.active.as_ref().is_some_and(|active| {
                active.owner == owner && active.first_ready_frame.is_some_and(|ready| ready < frame)
            })
    }

    pub(super) fn initial_ready(&mut self, frame: u64) {
        if let Some(active) = &mut self.active {
            active.first_ready_frame = Some(frame);
        }
    }

    pub(super) fn list_lines(&self) -> impl Iterator<Item = usize> + '_ {
        self.active
            .iter()
            .flat_map(|active| active.rows.iter())
            .filter_map(|(&line, entry)| entry.row.list.is_some().then_some(line))
    }

    pub(super) fn focused(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.focused)
    }

    pub(super) fn pending_list(&self, line: usize) -> bool {
        self.active
            .as_ref()
            .and_then(|active| active.rows.get(&line))
            .is_some_and(|entry| !entry.confirmed && entry.row.list.is_some())
    }

    pub(super) fn confirmed(&self, line: usize) -> bool {
        self.confirmed_entry(line).is_some()
    }

    pub(super) fn confirmed_bitmap_bytes(&self, line: usize) -> usize {
        self.confirmed_entry(line)
            .map_or(0, |entry| entry.row.bitmap_bytes())
    }

    fn confirmed_entry(&self, line: usize) -> Option<&Entry> {
        self.active
            .as_ref()
            .filter(|active| active.rows_generation == self.generation)
            .and_then(|active| active.rows.get(&line))
            .filter(|entry| entry.confirmed)
    }

    pub(super) fn row(&self, line: usize, raw: &str) -> Option<(Arc<Row>, bool)> {
        let active = self.active.as_ref()?;
        let entry = active.rows.get(&line)?;
        let plain_member = entry.row.values.is_empty()
            && entry.row.list.is_some()
            && matches!(&active.source, TextSource::Buffer(source)
                if source.line_range(line).is_some_and(|range| raw == &active.source[range]));
        (plain_member || (!entry.row.values.is_empty() && raw == entry.row.raw))
            .then(|| (entry.row.clone(), active.focused))
    }

    pub(super) fn summarized(&self, list: LongList) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active.rows_generation == self.generation
                && active
                    .summaries
                    .get(&(list.start as u32))
                    .is_some_and(|entry| entry.end == list.end)
        })
    }

    pub(super) fn summary(&self, key: ListKey) -> Option<ListSummary> {
        self.summary_for(LongList {
            start: key.member.list_start as usize,
            end: key.member.list_end as usize,
        })
    }

    pub(super) fn summary_for(&self, list: LongList) -> Option<ListSummary> {
        let active = self.active.as_ref()?;
        if active.rows_generation != self.generation {
            return None;
        }
        active
            .summaries
            .get(&(list.start as u32))
            .filter(|entry| entry.end == list.end)?
            .summary
    }

    #[cfg(test)]
    pub(super) fn publish(&mut self, batch: &Batch, rows: Vec<(usize, Row)>) -> bool {
        self.publish_with_summaries(batch, rows, Vec::new())
    }

    pub(super) fn publish_with_summaries(
        &mut self,
        batch: &Batch,
        rows: Vec<(usize, Row)>,
        summaries: Vec<(u32, Option<ListSummary>)>,
    ) -> bool {
        if !self.accepts(batch.generation, batch.owner, &batch.document) {
            return false;
        }
        self.commit_generation();
        self.extent_epoch = self.extent_epoch.wrapping_add(1);
        let active = self
            .active
            .as_mut()
            .expect("принимается только активный документ");
        active.center = batch.onscreen.first().copied().unwrap_or(active.center);
        active.rows.extend(rows.into_iter().map(|(line, row)| {
            (
                line,
                Entry {
                    row: Arc::new(row),
                    confirmed: true,
                },
            )
        }));
        for ((key, summary), list) in summaries.into_iter().zip(&batch.summarize) {
            debug_assert_eq!(key as usize, list.start);
            active.summaries.insert(
                key,
                SummaryEntry {
                    end: list.end,
                    summary,
                },
            );
        }
        let max_summaries = MAX_ROWS;
        if active.summaries.len() > max_summaries {
            // Отбрасываем далёкие сводки; текущий набор помещается в лимит.
            let keep_start = batch.summarize.first().map_or(0, |list| list.start as u32);
            let mut keys: Vec<_> = active.summaries.keys().copied().collect();
            keys.sort_unstable_by_key(|&key| key.abs_diff(keep_start));
            for key in keys.into_iter().skip(max_summaries) {
                active.summaries.remove(&key);
            }
        }
        self.trim(Some(&batch.visible));
        true
    }

    fn trim(&mut self, visible: Option<&BTreeSet<usize>>) {
        let mut cost = Cost::default();
        for entry in self.active.iter().flat_map(|active| active.rows.values()) {
            cost.change(entry, false, true);
        }
        for entry in self.recent.iter().flat_map(|recent| recent.rows.values()) {
            cost.change(entry, true, true);
        }
        while cost.rows > MAX_ROWS
            || cost.bitmap > MAX_BITMAP_BYTES
            || cost.inactive_cpu > MAX_INACTIVE_CPU_BYTES
        {
            if let Some(recent) = self.recent.front_mut() {
                let (line, _) = recent
                    .rows
                    .iter()
                    .max_by_key(|(line, _)| line.abs_diff(recent.center))
                    .expect("пустые вкладки не занимают запас");
                let line = *line;
                if let Some(entry) = recent.rows.remove(&line) {
                    cost.change(&entry, true, false);
                }
                if recent.rows.is_empty() {
                    self.recent.pop_front();
                }
            } else if let Some(active) = &mut self.active {
                let Some((&line, _)) = active.rows.iter().max_by_key(|(line, _)| {
                    (
                        !visible.is_some_and(|visible| visible.contains(line)),
                        line.abs_diff(active.center),
                    )
                }) else {
                    break;
                };
                if let Some(entry) = active.rows.remove(&line) {
                    cost.change(&entry, false, false);
                }
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        presentation::{EditorBatch, EditorInput},
        ui::editor::{
            color_preview::{Styled, Value},
            test_fixture,
        },
        workspace::FileId,
    };
    use std::time::Instant;

    fn batch(doc: &EditorDocument, lines: impl IntoIterator<Item = usize>) -> Batch {
        let rows: BTreeSet<_> = lines.into_iter().collect();
        Batch {
            generation: 1,
            owner: owner(doc),
            document: doc.document.clone(),
            visible: rows.clone(),
            onscreen: rows.clone(),
            rows,
            bitmap_budget: MAX_BITMAP_BYTES,
            summarize: Vec::new(),
            active_lists: BTreeSet::new(),
        }
    }

    fn row(raw: &str) -> Row {
        Row {
            list: None,
            raw: raw.into(),
            values: vec![Value {
                range: 0..raw.len(),
                interior: 0..raw.len(),
                styled: Styled {
                    text: "готовый результат".into(),
                    spans: Vec::new(),
                },
                boundaries: Arc::from([]),
                bitmap: None,
            }],
        }
    }

    #[test]
    fn parked_entries_require_current_revision_and_confirmed_semantics() {
        let (mut workspace, mut a) =
            test_fixture::editor("first: '&aAlpha'\nsecond: 'B'", "a.yml", true);
        let (_, mut b) = test_fixture::editor("x: '&bBeta'", "b.yml", true);
        b.id = FileId::ServerProperties;
        let mut cache = Cache::new(1);
        cache.begin(1, &a, SyntaxFormat::Yaml, 1, true);
        let raw = a.document.line(0).to_owned();
        let old = batch(&a, [0]);
        assert!(cache.publish(&old, vec![(0, row(&raw))]));
        cache.begin(1, &b, SyntaxFormat::Yaml, 2, true);
        assert!(!cache.publish(&old, vec![(0, row(&raw))]));
        cache.begin(1, &a, SyntaxFormat::Yaml, 3, true);
        assert!(cache.confirmed(0));

        // Правка другой строки меняет ревизию. Ту же строку ещё можно
        // рисовать в активной вкладке, но уже нельзя паркинговать.
        let end = a.document.text.len();
        let feedback = workspace.apply_editor_batch(
            EditorBatch {
                id: a.id,
                epoch: a.epoch,
                generation: a.generation,
                revision: a.editor_buffer.as_ref().unwrap().revision,
                commands: vec![EditorInput::ReplaceRange {
                    range: end..end,
                    text: " # правка".into(),
                }],
            },
            Instant::now(),
        );
        assert!(feedback.changed);
        test_fixture::sync(&workspace, &mut a);
        cache.begin(1, &a, SyntaxFormat::Yaml, 4, true);
        assert!(cache.row(0, &raw).is_some());
        assert!(!cache.confirmed(0));
        assert!(!cache.accepts(old.generation, old.owner, &old.document));
        cache.begin(1, &b, SyntaxFormat::Yaml, 5, true);
        cache.begin(1, &a, SyntaxFormat::Yaml, 6, true);
        assert!(cache.row(0, &raw).is_none());
    }

    #[test]
    fn list_backdrop_is_retained_with_pixels_not_as_current_structure() {
        use super::super::ListKey;
        use msstudio_app::workspace::color_preview_value::{line_values, literal_list_member};

        let (mut workspace, mut doc) = test_fixture::editor(
            "list:\n  - '&aFirst'\n  - '&bSecond'\nother: 'unchanged'\n",
            "list.yml",
            true,
        );
        let make = |doc: &EditorDocument, line| {
            let raw = doc.document.line(line);
            let mut row = row(raw);
            let value = line_values(&doc.document, doc.document.line_range(line), false)
                .pop()
                .unwrap();
            row.list = Some(ListKey {
                revision: doc.editor_buffer.as_ref().unwrap().revision,
                member: literal_list_member(&doc.document, &value.range).unwrap(),
                literal: [
                    (value.range.start - doc.document.line_range(line).start) as u16,
                    (value.range.end - doc.document.line_range(line).start) as u16,
                ],
                interior: [
                    (value.range.start - doc.document.line_range(line).start + 1) as u16,
                    (value.range.end - doc.document.line_range(line).start - 1) as u16,
                ],
            });
            row
        };
        let mut cache = Cache::new(1);
        let before = batch(&doc, [1, 2]);
        let old = [make(&doc, 1), make(&doc, 2)];
        let old_markers = old.each_ref().map(|row| row.list);
        cache.begin(1, &doc, SyntaxFormat::Yaml, 1, false);
        assert!(cache.publish(&before, (1..=2).zip(old).collect()));

        let at = doc.document.text.find("unchanged").unwrap();
        let change = workspace.apply_editor_batch(
            EditorBatch {
                id: doc.id,
                epoch: doc.epoch,
                generation: doc.generation,
                revision: doc.editor_buffer.as_ref().unwrap().revision,
                commands: vec![EditorInput::ReplaceRange {
                    range: at..at + 9,
                    text: "edited".into(),
                }],
            },
            Instant::now(),
        );
        assert!(change.changed);
        test_fixture::sync(&workspace, &mut doc);
        cache.begin(1, &doc, SyntaxFormat::Yaml, 2, false);
        for (line, previous) in (1..=2).zip(old_markers) {
            assert!(!cache.confirmed(line));
            let (retained, _) = cache.row(line, doc.document.line(line)).unwrap();
            assert!(retained.list == previous);
        }
        assert!(!cache.accepts(before.generation, before.owner, &before.document));
    }

    #[test]
    fn large_list_summary_survives_unrelated_edit_and_rejects_changed_list() {
        let (mut workspace, mut doc) = test_fixture::editor(
            &format!(
                "list:\n  - '&aFirst'\n{}other: 'unchanged'\n",
                "  - 'plain'\n".repeat(150)
            ),
            "list.yml",
            true,
        );
        let value = msstudio_app::workspace::color_preview_value::line_values(
            &doc.document,
            doc.document.line_range(1),
            false,
        )
        .pop()
        .unwrap();
        let member = msstudio_app::workspace::color_preview_value::literal_list_member(
            &doc.document,
            &value.range,
        )
        .unwrap();
        let key = super::super::ListKey {
            revision: doc.editor_buffer.as_ref().unwrap().revision,
            member,
            literal: [4, 13],
            interior: [5, 12],
        };
        let list = super::super::LongList {
            start: member.list_start as usize,
            end: member.list_end as usize,
        };
        let mut cache = Cache::new(1);
        let mut batch = batch(&doc, [1]);
        batch.summarize.push(list);
        cache.begin(1, &doc, SyntaxFormat::Yaml, 1, true);
        let summary = ListSummary {
            first: 1,
            last: 151,
            left: (1, [4, 13]),
            widest: (151, [4, 13]),
            has_preview: true,
        };
        assert!(cache.publish_with_summaries(
            &batch,
            Vec::new(),
            vec![(member.list_start, Some(summary))],
        ));
        assert!(cache.summary(key).is_some());
        for (frame, (needle, replacement, retained)) in
            [("unchanged", "edited", true), ("First", "Other", false)]
                .into_iter()
                .enumerate()
        {
            let at = doc.document.text.find(needle).unwrap();
            let feedback = workspace.apply_editor_batch(
                EditorBatch {
                    id: doc.id,
                    epoch: doc.epoch,
                    generation: doc.generation,
                    revision: doc.editor_buffer.as_ref().unwrap().revision,
                    commands: vec![EditorInput::ReplaceRange {
                        range: at..at + needle.len(),
                        text: replacement.into(),
                    }],
                },
                Instant::now(),
            );
            assert!(feedback.changed);
            test_fixture::sync(&workspace, &mut doc);
            cache.begin(1, &doc, SyntaxFormat::Yaml, frame as u64 + 2, true);
            assert_eq!(cache.summary(key).is_some(), retained);
            assert_eq!(cache.summarized(list), retained);
        }
    }

    #[test]
    fn the_row_limit_is_shared_and_evicts_inactive_rows_first() {
        let (_, a) = test_fixture::editor("first: '&aAlpha'", "a.yml", true);
        let (_, mut b) = test_fixture::editor("second: '&bBeta'", "b.yml", true);
        b.id = FileId::ServerProperties;
        let mut cache = Cache::new(1);
        let lines = 0..MAX_ROWS;
        cache.begin(1, &a, SyntaxFormat::Yaml, 1, true);
        assert!(cache.publish(
            &batch(&a, lines.clone()),
            lines.clone().map(|i| (i, row("A"))).collect()
        ));
        cache.begin(1, &b, SyntaxFormat::Yaml, 2, true);
        assert!(cache.publish(
            &batch(&b, lines.clone()),
            lines.map(|i| (i, row("B"))).collect()
        ));
        assert_eq!(cache.active.as_ref().unwrap().rows.len(), MAX_ROWS);
        assert!(cache.recent.is_empty());
        cache.begin(1, &a, SyntaxFormat::Yaml, 3, true);
        assert!(cache.row(0, "A").is_none());
        cache.begin(2, &b, SyntaxFormat::Yaml, 4, true);
        assert!(cache.row(0, "B").is_none());
        assert!(cache.recent.is_empty());
    }

    #[test]
    fn raster_and_inactive_cpu_budgets_are_shared_across_tabs() {
        use super::super::BitmapView;
        use eframe::egui::{Color32, ColorImage, Context, TextureOptions};

        let (_, a) = test_fixture::editor("first: '&aAlpha'", "a.yml", true);
        let (_, mut b) = test_fixture::editor("second: '&bBeta'", "b.yml", true);
        b.id = FileId::ServerProperties;
        let mut cache = Cache::new(1);
        let ctx = Context::default();
        let bitmap_row = || {
            let mut row = row("{}");
            // Геометрия имитирует крупный логический растр, не создавая
            // многомегабайтный массив пикселей в headless-тесте лимита.
            let bitmap = BitmapView {
                texture: ctx.load_texture(
                    "test",
                    ColorImage::filled([1, 1], Color32::WHITE),
                    TextureOptions::NEAREST,
                ),
                width: 1000,
                height: 750,
                obfuscation: None,
                fallbacks: Vec::new(),
                caret_x: Vec::new(),
            };
            row.values[0].bitmap = Some(Arc::new(bitmap));
            row
        };
        cache.begin(1, &a, SyntaxFormat::Yaml, 1, true);
        assert!(cache.publish(&batch(&a, [0]), vec![(0, bitmap_row())]));
        cache.begin(1, &b, SyntaxFormat::Yaml, 2, true);
        assert_eq!(cache.recent.len(), 1);
        assert!(cache.publish(&batch(&b, [0]), vec![(0, bitmap_row())]));
        assert!(cache.confirmed(0));
        assert!(cache.recent.is_empty());

        let mut oversize = row("{}");
        oversize.values[0].styled.text = "x".repeat(MAX_INACTIVE_CPU_BYTES);
        assert!(cache.publish(&batch(&b, [0]), vec![(0, oversize)]));
        cache.begin(1, &a, SyntaxFormat::Yaml, 3, true);
        assert!(cache.recent.is_empty());
    }
}
