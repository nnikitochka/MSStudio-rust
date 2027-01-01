//! Один файловый worker на UI-контекст. Публикация масок только для
//! видимых владельцев; предыдущий успешно нарисованный слой живёт на GPU.
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        Arc, Mutex, Weak,
        mpsc::{self, SyncSender},
    },
    time::Duration,
};

use eframe::egui::{self, Context, Id};
use msstudio::minecraft_fonts::render::{GlyphSamples, ObfuscationCatalog};

const MAX_KEYS: usize = 512;
const MAX_SAMPLE_BYTES: usize = 32_000;
const MAX_ROWS: usize = 144;

type GlyphKey = (i32, usize);

#[derive(Clone)]
pub(super) struct ReadyBatch {
    pub(super) phase: u64,
    pub(super) offset: usize,
    pub(super) keys: Arc<[GlyphKey]>,
    pub(super) glyphs: Arc<GlyphSamples>,
}

#[derive(Clone)]
struct Request {
    owner: Id,
    catalog: Arc<ObfuscationCatalog>,
    shape: u64,
    phase: u64,
    offset: usize,
    keys: Arc<[GlyphKey]>,
}

struct Answer {
    request: Request,
    taken: usize,
    glyphs: Option<Arc<GlyphSamples>>,
}

struct Work {
    rows: Vec<Request>,
}

#[derive(Default)]
struct Inbox {
    active: bool,
    busy: bool,
    answer: Vec<Answer>,
}

struct Worker {
    inbox: Arc<Mutex<Inbox>>,
    submit: SyncSender<Work>,
}

impl Worker {
    fn new() -> Option<Self> {
        Self::with_idle(Duration::from_secs(10))
    }

    fn with_idle(idle: Duration) -> Option<Self> {
        let (submit, rx) = mpsc::sync_channel::<Work>(1);
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let target = inbox.clone();
        std::thread::Builder::new()
            .name("msstudio-minecraft-ink".into())
            .spawn(move || {
                // Пока очередь пуста, поток спит; затем полностью
                // освобождается. У worker нет Context: только видимая
                // анимация UI задаёт repaint, никакого busy loop.
                while let Ok(work) = rx.recv_timeout(idle) {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        sample_visible(&work.rows)
                    }))
                    .unwrap_or_default();
                    let mut state = target.lock().unwrap();
                    state.busy = false;
                    if state.active {
                        state.answer = result;
                    }
                }
            })
            .ok()?;
        Some(Self { inbox, submit })
    }

    fn send(&self, work: Work) -> Result<(), Work> {
        self.inbox.lock().unwrap().busy = true;
        self.submit.try_send(work).map_err(|error| {
            self.inbox.lock().unwrap().busy = false;
            match error {
                mpsc::TrySendError::Full(work) | mpsc::TrySendError::Disconnected(work) => work,
            }
        })
    }
}

/// Сначала объединяем все выбранные строки одного каталога. При исчерпании
/// общего лимита отрезаем целые строки, а длинную строку — по границе глифа.
/// Смещения остальных строк обслуживаются круговым планировщиком.
fn sample_visible(rows: &[Request]) -> Vec<Answer> {
    let mut group = Vec::with_capacity(rows.len());
    let mut results = Vec::with_capacity(rows.len());
    let mut remaining = MAX_SAMPLE_BYTES;
    let mut keys = Vec::with_capacity(MAX_KEYS);
    for (index, row) in rows.iter().enumerate() {
        if rows[..index]
            .iter()
            .any(|previous| Arc::ptr_eq(&previous.catalog, &row.catalog))
        {
            continue;
        }
        group.clear();
        group.extend(
            rows[index..]
                .iter()
                .filter(|candidate| Arc::ptr_eq(&candidate.catalog, &row.catalog)),
        );
        let mut start = 0;
        while start < group.len() && remaining > 0 {
            let mut rows = group.len() - start;
            let mut first_len = group[start].keys.len();
            loop {
                keys.clear();
                keys.extend_from_slice(&group[start].keys[..first_len]);
                for row in &group[start + 1..start + rows] {
                    keys.extend_from_slice(&row.keys);
                }
                match group[start].catalog.sample(&keys, remaining) {
                    Ok(glyphs) => {
                        remaining -= glyphs.bytes();
                        let glyphs = Arc::new(glyphs);
                        for (index, row) in group[start..start + rows].iter().enumerate() {
                            results.push(Answer {
                                request: (*row).clone(),
                                taken: if index == 0 {
                                    first_len
                                } else {
                                    row.keys.len()
                                },
                                glyphs: Some(glyphs.clone()),
                            });
                        }
                        start += rows;
                        break;
                    }
                    Err(_) if rows > 1 => rows = rows.div_ceil(2),
                    Err(_) if first_len > 1 => first_len = first_len.div_ceil(2),
                    Err(_) => {
                        if remaining != MAX_SAMPLE_BYTES {
                            // Одиночный знак может уже не помещаться в
                            // остаток, но получить полный бюджет следующего кадра.
                            return results;
                        }
                        // Не повторяем непрерывно ошибку чтения/лимита одной
                        // и той же видимой геометрии. GPU оставляет старую маску.
                        results.push(Answer {
                            request: group[start].clone(),
                            taken: 0,
                            glyphs: None,
                        });
                        start += 1;
                        break;
                    }
                }
            }
        }
    }
    results
}

struct Progress {
    catalog: Weak<ObfuscationCatalog>,
    shape: u64,
    next: usize,
    seen: u64,
    failed: bool,
}

impl Progress {
    fn new(catalog: &Arc<ObfuscationCatalog>, shape: u64, seen: u64) -> Self {
        Self {
            catalog: Arc::downgrade(catalog),
            shape,
            next: 0,
            seen,
            failed: false,
        }
    }

    fn accepts(&self, catalog: &Arc<ObfuscationCatalog>, shape: u64) -> bool {
        self.shape == shape && self.catalog.as_ptr() == Arc::as_ptr(catalog)
    }
}

#[derive(Default)]
struct Sampler {
    pass: u64,
    cursor: u64,
    progress: HashMap<Id, Progress>,
    requests: Vec<Request>,
    answers: Vec<Answer>,
    worker: Option<Worker>,
    busy: bool,
}

impl Sampler {
    fn poll(&mut self) {
        self.busy = false;
        if let Some(worker) = &self.worker {
            let mut inbox = worker.inbox.lock().unwrap();
            self.busy = inbox.busy;
            self.answers = std::mem::take(&mut inbox.answer);
        }
    }

    fn ready(
        &mut self,
        catalog: &Arc<ObfuscationCatalog>,
        owner: Id,
        keys: &[GlyphKey],
        phase: u64,
    ) -> Option<ReadyBatch> {
        if phase == 0 || keys.is_empty() || keys.len() > MAX_KEYS {
            return None;
        }
        if let Some(worker) = &self.worker {
            worker.inbox.lock().unwrap().active = true;
        }
        // Фаза не входит в геометрию: при перегрузке следующая заявка
        // продолжает маску строки с того знака, где остановилась предыдущая.
        let mut hasher = DefaultHasher::new();
        keys.len().hash(&mut hasher);
        for (bucket, _) in keys {
            bucket.hash(&mut hasher);
        }
        let shape = hasher.finish();
        if self.progress.len() >= MAX_ROWS && !self.progress.contains_key(&owner) {
            return None;
        }
        let progress = self
            .progress
            .entry(owner)
            .or_insert_with(|| Progress::new(catalog, shape, self.pass));
        if !progress.accepts(catalog, shape) {
            *progress = Progress::new(catalog, shape, self.pass);
        }
        progress.seen = self.pass;
        let mut display = None;
        if let Some(index) = self
            .answers
            .iter()
            .position(|answer| answer.request.owner == owner)
        {
            let answer = self.answers.swap_remove(index);
            let request = answer.request;
            let captured = &request.keys[..answer.taken];
            let end = request.offset + captured.len();
            if Arc::ptr_eq(catalog, &request.catalog)
                && shape == request.shape
                && request.offset == progress.next
                && keys
                    .get(request.offset..end)
                    .is_some_and(|current| current.iter().zip(captured).all(|(a, b)| a.0 == b.0))
            {
                if let Some(glyphs) = answer.glyphs {
                    progress.next = end % keys.len();
                    display = Some(ReadyBatch {
                        phase: request.phase,
                        offset: request.offset,
                        keys: if captured.len() == request.keys.len() {
                            request.keys.clone()
                        } else {
                            captured.into()
                        },
                        glyphs,
                    });
                } else {
                    progress.failed = true;
                }
            }
        }
        let offset = progress.next;
        let failed = progress.failed;
        if !self.busy && !failed && self.requests.iter().all(|request| request.owner != owner) {
            self.queue(catalog, owner, shape, phase, offset, &keys[offset..]);
        }
        display
    }

    fn muted(&mut self, owner: Id, catalog: &Arc<ObfuscationCatalog>) -> bool {
        let Some(progress) = self.progress.get_mut(&owner) else {
            return false;
        };
        if !progress.failed || progress.catalog.as_ptr() != Arc::as_ptr(catalog) {
            return false;
        }
        progress.seen = self.pass;
        true
    }

    fn queue(
        &mut self,
        catalog: &Arc<ObfuscationCatalog>,
        owner: Id,
        shape: u64,
        phase: u64,
        offset: usize,
        keys: &[GlyphKey],
    ) {
        // Удерживаем первые MAX_KEYS в круглой очереди владельцев. Бюджет
        // общий, не на строку/каталог. Не нужно копить все хвосты viewport.
        let rank = owner.value().wrapping_sub(self.cursor);
        let insertion = self
            .requests
            .partition_point(|entry| entry.owner.value().wrapping_sub(self.cursor) < rank);
        let prior = self.requests[..insertion]
            .iter()
            .map(|row| row.keys.len())
            .sum::<usize>();
        if prior >= MAX_KEYS {
            return;
        }
        let mut remaining = MAX_KEYS - prior;
        let take = keys.len().min(remaining);
        remaining -= take;
        let mut end = insertion;
        while end < self.requests.len() && self.requests[end].keys.len() <= remaining {
            remaining -= self.requests[end].keys.len();
            end += 1;
        }
        // Сначала освобождаем вытесняемые, потом копируем новые ключи.
        self.requests.truncate(end);
        self.requests.insert(
            insertion,
            Request {
                owner,
                catalog: catalog.clone(),
                shape,
                phase,
                offset,
                keys: keys[..take].into(),
            },
        );
    }

    fn end(&mut self) {
        let visible = self.progress.values().any(|entry| entry.seen == self.pass);
        self.progress.retain(|_, entry| entry.seen == self.pass);
        // Результат должен использоваться в текущем проходе. Следующая
        // пачка имеет право занять бюджет только после освобождения этой.
        self.answers.clear();
        if !visible {
            self.progress = HashMap::new();
            self.requests = Vec::new();
            self.answers = Vec::new();
            if let Some(worker) = &self.worker {
                let mut inbox = worker.inbox.lock().unwrap();
                inbox.active = false;
                inbox.answer.clear();
                self.busy = inbox.busy;
            }
        }
        if !self.busy && !self.requests.is_empty() {
            let mut work = Work {
                rows: std::mem::take(&mut self.requests),
            };
            // После успешного шага сдвигаемся на ближайшего следующего
            // владельца. Если дорогостоящая строка ограничила пачку,
            // соседи получат возможность обновления в следующей.
            self.cursor = work.rows[0].owner.value().wrapping_add(1);
            if let Some(worker) = &self.worker {
                match worker.send(work) {
                    Ok(()) => {
                        return;
                    }
                    Err(returned) => work = returned,
                }
            }
            self.worker = Worker::new();
            if let Some(worker) = &self.worker {
                worker.inbox.lock().unwrap().active = true;
                if worker.send(work).is_err() {
                    self.worker = None;
                }
            }
        }
        // Короткое раскрытие строки под кареткой и технически скрытый
        // кадр освобождают выборки, но не раскручивают новый worker сразу
        // после следующего показа. Сам OS-поток заснёт и завершится по idle.
    }
}

impl egui::plugin::Plugin for Sampler {
    fn debug_name(&self) -> &'static str {
        "Minecraft obfuscation samples"
    }

    fn on_begin_pass(&mut self, _ui: &mut egui::Ui) {
        // При первом позднем вызове egui зарегистрировал plugin уже после
        // снимка hooks. Не отправляем старую заявку в следующем проходе,
        // если пользователь успел скрыть окно.
        self.pass = self.pass.wrapping_add(1);
        self.requests.clear();
        self.poll();
    }

    fn on_end_pass(&mut self, _ui: &mut egui::Ui) {
        self.end();
    }
}

/// Неподвижный режим использует исходный готовый растр и не регистрирует
/// запрос. Полноценная строка или её кусок публикуются один раз и могут
/// быть сразу загружены в стабильные позиции GPU-атласа.
pub(super) fn ready(
    ctx: &Context,
    catalog: &Arc<ObfuscationCatalog>,
    owner: Id,
    keys: &[GlyphKey],
    phase: u64,
) -> Option<ReadyBatch> {
    if phase == 0 {
        return None;
    }
    ctx.plugin_or_default::<Sampler>()
        .lock()
        .ready(catalog, owner, keys, phase)
}

/// Не заводим службу и не будим окно при неустранимой ошибке чтения
/// текущего индекса. Повторный настоящий показ получает новую попытку.
pub(super) fn muted(ctx: &Context, owner: Id, catalog: &Arc<ObfuscationCatalog>) -> bool {
    ctx.plugin_opt::<Sampler>()
        .is_some_and(|plugin| plugin.lock().muted(owner, catalog))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    use msstudio::minecraft_fonts::{FontBundle, FontProvider, render::PreviewGlyphs};
    use msstudio::text_colors::{FormatPolicy, parse};

    fn fixture() -> (Arc<ObfuscationCatalog>, i32) {
        let pixels = [255u8, 24, 42, 255].repeat(128 * 128);
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&pixels, 128, 128, ExtendedColorType::Rgba8)
            .unwrap();
        let chars = (0..8)
            .map(|row| {
                (0..8)
                    .map(|col| char::from_u32(0x100 + row * 8 + col).unwrap())
                    .collect::<String>()
            })
            .collect();
        let bundle = FontBundle {
            version: "fixture".into(),
            partial: false,
            needs_legacy_upgrade: false,
            obfuscation: Default::default(),
            providers: vec![FontProvider::Bitmap {
                png: png.into(),
                chars,
                height: 8,
                ascent: 7,
            }],
        };
        let styled = parse("&kĀ", FormatPolicy::LOGS);
        let preview = PreviewGlyphs::new(&bundle, styled.text.chars())
            .unwrap()
            .with_obfuscation(&bundle)
            .render_inline(&styled.text, &styled.spans, [255; 3], 2048, 4_000_000)
            .unwrap()
            .obfuscation
            .unwrap();
        let bucket = preview.cells[0].bucket;
        assert_eq!(preview.catalog.bucket_len(bucket), 64);
        (preview.catalog, bucket)
    }

    #[test]
    fn sampler_groups_rows_once_and_caps_total_payload() {
        let (catalog, bucket) = fixture();
        let mut state = Sampler::default();
        for row in 0..30 {
            state.ready(
                &catalog,
                Id::unique(("sampler-fixture", row)),
                &[(bucket, 0); 32],
                1,
            );
        }
        let count = state
            .requests
            .iter()
            .map(|row| row.keys.len())
            .sum::<usize>();
        assert!(count <= MAX_KEYS);
        let answers = sample_visible(&state.requests);
        assert!(answers.len() > 1);
        assert!(answers.iter().all(|answer| Arc::ptr_eq(
            answers[0].glyphs.as_ref().unwrap(),
            answer.glyphs.as_ref().unwrap()
        )));
        assert!(answers[0].glyphs.as_ref().unwrap().bytes() <= MAX_SAMPLE_BYTES);
    }

    #[test]
    fn sampler_round_robin_admits_all_owners_under_overload() {
        let (catalog, bucket) = fixture();
        let mut owners = (0..5)
            .map(|row| Id::unique(("sampler-fair", row)))
            .collect::<Vec<_>>();
        let mut state = Sampler::default();
        let mut served = Vec::new();
        // Каждая строка в одиночку занимает всю пачку.
        for phase in 1..=5 {
            for &owner in &owners {
                state.ready(&catalog, owner, &[(bucket, 0); MAX_KEYS], phase);
            }
            assert_eq!(state.requests.len(), 1);
            let owner = state.requests[0].owner;
            served.push(owner);
            state.cursor = owner.value().wrapping_add(1);
            state.requests.clear();
        }
        owners.sort_unstable_by_key(|owner| owner.value());
        served.sort_unstable_by_key(|owner| owner.value());
        assert_eq!(owners, served);
    }

    #[test]
    fn sampler_long_expensive_row_rotates_offset_without_reusing_wrong_shape() {
        let (catalog, bucket) = fixture();
        let owner = Id::unique("sampler-long");
        let keys = (0..64).map(|index| (bucket, index)).collect::<Vec<_>>();
        let mut state = Sampler::default();
        state.ready(&catalog, owner, &keys, 1);
        state.answers = sample_visible(&state.requests);
        state.requests.clear();
        let result = state.ready(&catalog, owner, &keys, 2).unwrap();
        assert_eq!(result.phase, 1);
        assert_eq!(result.offset, 0);
        assert!(!result.keys.is_empty());
        assert!(result.keys.len() < keys.len());
        assert_eq!(state.requests[0].offset, result.keys.len());
        assert!(result.glyphs.bytes() <= MAX_SAMPLE_BYTES);
        state.answers = sample_visible(&state.requests);
        state.requests.clear();
        let changed = [(bucket + 1, 0); 64];
        assert!(state.ready(&catalog, owner, &changed, 3).is_none());
        assert_eq!(state.requests[0].offset, 0);
    }

    #[test]
    fn sampler_retires_permanent_error_until_owner_disappears() {
        let (catalog, bucket) = fixture();
        let owner = Id::unique("sampler-permanent-error");
        let keys = [(bucket, 0)];
        let mut state = Sampler::default();
        state.ready(&catalog, owner, &keys, 1);
        state.answers.push(Answer {
            request: state.requests.pop().unwrap(),
            taken: 0,
            glyphs: None,
        });
        assert!(state.ready(&catalog, owner, &keys, 2).is_none());
        assert!(state.requests.is_empty());
        state.pass += 1;
        assert!(state.muted(owner, &catalog));
        state.end();
        assert!(state.progress.contains_key(&owner));
        state.pass += 1;
        state.end();
        assert!(!state.muted(owner, &catalog));
        state.ready(&catalog, owner, &keys, 3);
        assert_eq!(state.requests.len(), 1);
    }

    #[test]
    fn sampler_short_hidden_pass_reuses_worker_without_retaining_samples() {
        let (catalog, bucket) = fixture();
        let owner = Id::unique("sampler-hidden-worker");
        let mut state = Sampler {
            worker: Worker::new(),
            ..Default::default()
        };
        let original = state.worker.as_ref().unwrap().inbox.clone();
        let keys = [(bucket, 0)];
        state.ready(&catalog, owner, &keys, 1);
        // Публикация реального pass завершилась; следующий viewport скрыт.
        state.pass += 1;
        state.end();
        assert!(state.progress.is_empty() && state.requests.is_empty() && state.answers.is_empty());
        assert!(Arc::ptr_eq(
            &original,
            &state.worker.as_ref().unwrap().inbox
        ));
        assert!(!original.lock().unwrap().active);
        state.pass += 1;
        state.ready(&catalog, owner, &keys, 2);
        state.end();
        assert!(Arc::ptr_eq(
            &original,
            &state.worker.as_ref().unwrap().inbox
        ));
    }

    #[test]
    fn sampler_off_never_registers_worker_or_context_plugin() {
        let (catalog, bucket) = fixture();
        let ctx = Context::default();
        assert!(ready(&ctx, &catalog, Id::unique("sampler-off"), &[(bucket, 0)], 0).is_none());
        assert!(!muted(&ctx, Id::unique("sampler-off"), &catalog));
        assert!(ctx.plugin_opt::<Sampler>().is_none());
    }
}
