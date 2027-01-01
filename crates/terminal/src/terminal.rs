//! Одна локальная сессия терминала. PTY и ANSI-автомат живут вне GUI;
//! из сетки считывается только видимая область, а не история вывода.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

use crate::projects::ProcessIdentity;
use crate::projects::{
    ProjectError, ProjectId, ProjectRepository, RootBinding, ServerCoreKind, ServerLaunch,
};
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config, Osc52, TermMode, viewport_to_point},
};

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod ingress;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod java;
mod metrics;
mod screen;
mod screen_links;
mod tabs;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(windows)]
mod windows;
pub use alacritty_terminal::{
    term::{TermMode as Mode, cell::Flags},
    vte::ansi::{CursorShape as Shape, Rgb as RGB},
};
pub use metrics::ServerMetrics;
pub use screen::{CellView, CursorView, Screen, TerminalPalette};
pub use screen_links::TerminalLink;
pub use tabs::{MAX_SESSIONS, SessionGroup, Sessions, Tab, TabId};

pub const HISTORY: usize = 3_000;
pub const MAX_COLS: u16 = 300;
pub const MAX_ROWS: u16 = 120;
pub const MAX_INPUT: usize = 64 * 1024;
const QUEUE_LIMIT: usize = 256 * 1024;
const COMMAND_LIMIT: usize = 256;

/// The engine grows history storage in 1000-row chunks; once the configured
/// history is saturated, no further reserve is needed for normal scrolling.
/// Preserve all logical rows, cursor, selection and capacity limit. Do not
/// shrink on every output or while the alternate screen is active.
#[derive(Default)]
struct HistoryReserve {
    trimmed: bool,
}
impl HistoryReserve {
    fn resized(&mut self) {
        self.trimmed = false;
    }
    fn trim_full<T: EventListener>(&mut self, term: &mut Term<T>) {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        if term.grid().history_size() < HISTORY {
            self.trimmed = false;
        } else if !self.trimmed {
            term.grid_mut().truncate();
            self.trimmed = true;
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Directory {
    Home,
    Assembly {
        project: ProjectId,
        binding: RootBinding,
    },
    Unavailable,
}

/// Процесс задаётся типом, а не инструкцией, напечатанной в оболочке.
pub enum Program {
    Shell(Directory),
    Server(ServerLaunch),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Directory,
    Shell,
    Java,
    ServerJar,
    ServerSettings,
    Pty,
    Platform,
    Worker,
    OutputLimit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Starting,
    Running {
        shell: Arc<str>,
        directory: Arc<PathBuf>,
    },
    Stopping,
    Closing,
    Exited(Option<i32>),
    Failed(Failure),
}
impl Status {
    pub fn live(&self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running { .. } | Self::Stopping | Self::Closing
        )
    }
    pub fn accepts_input(&self) -> bool {
        matches!(self, Self::Running { .. } | Self::Stopping)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}
impl Size {
    pub fn new(columns: u16, rows: u16, cell_width: u16, cell_height: u16) -> Self {
        Self {
            columns: columns.clamp(2, MAX_COLS),
            rows: rows.clamp(1, MAX_ROWS),
            cell_width: cell_width.max(1),
            cell_height: cell_height.max(1),
        }
    }
    fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.rows,
            num_cols: self.columns,
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }
}
impl Default for Size {
    fn default() -> Self {
        Self::new(80, 24, 8, 19)
    }
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.columns as usize
    }
}

#[derive(Clone, Copy)]
pub struct CellPosition {
    pub row: usize,
    pub column: usize,
    pub right_half: bool,
}

pub enum Input {
    Bytes(Vec<u8>),
    Paste(String),
}
impl Input {
    fn len(&self) -> usize {
        match self {
            Self::Bytes(b) => b.len(),
            Self::Paste(s) => s.len() + 16,
        }
    }
    fn encode(self, mode: TermMode) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Paste(text) => {
                // Не разрешаем буферу вставки внедрять завершение bracketed paste
                // или другие управляющие команды. CR/LF и табуляция — обычный текст.
                let mut bytes = Vec::with_capacity(text.len() + 16);
                let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
                if bracketed {
                    bytes.extend_from_slice(b"\x1b[200~");
                }
                let mut chars = text.chars().peekable();
                while let Some(c) = chars.next() {
                    match c {
                        '\r' => {
                            if chars.peek() == Some(&'\n') {
                                chars.next();
                            }
                            bytes.push(if bracketed { b'\n' } else { b'\r' });
                        }
                        '\n' => bytes.push(if bracketed { b'\n' } else { b'\r' }),
                        '\t' => bytes.push(b'\t'),
                        c if !c.is_control() => {
                            let mut utf8 = [0; 4];
                            bytes.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
                        }
                        _ => {}
                    }
                }
                if bracketed {
                    bytes.extend_from_slice(b"\x1b[201~");
                }
                bytes
            }
        }
    }
}
/// Локальные намерения полосы прокрутки, не байты ввода PTY.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollbackAction {
    TopLine(usize),
    Bottom,
    PageUp,
    PageDown,
    Lines(i32),
}
impl ScrollbackAction {
    fn absolute(self) -> bool {
        matches!(self, Self::TopLine(_) | Self::Bottom)
    }

    fn apply(self, term: &mut Term<Listener>) {
        // Нельзя применить запоздалый UI-жест к альтернативному экрану.
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let scroll = match self {
            Self::TopLine(line) => {
                let offset = term.grid().history_size().saturating_sub(line);
                Scroll::Delta(offset as i32 - term.grid().display_offset() as i32)
            }
            Self::Bottom => Scroll::Bottom,
            Self::PageUp => Scroll::PageUp,
            Self::PageDown => Scroll::PageDown,
            Self::Lines(lines) => Scroll::Delta(lines),
        };
        // В отличие от Bottom клавиатурного ввода, этот жест не снимает selection.
        term.scroll_display(scroll);
    }
}

// Opposite directions must remain ordered: clamping at either endpoint
// makes (+n) followed by (-n) observably different from their sum.
fn same_direction(old: i32, new: i32) -> bool {
    old == 0 || new == 0 || old.signum() == new.signum()
}

#[derive(Clone, Copy)]
enum ViewOp {
    Scroll(i32),
    Scrollback(ScrollbackAction),
    Bottom,
    Select(CellPosition, bool),
    SelectAll,
    // One ordered local operation. Do not separately enqueue scrolling
    // and a viewport-relative selection point against changing history.
    AdvanceSelection(i32, u64),
}
impl ViewOp {
    fn apply_current(self, term: &mut Term<Listener>, selection_epoch: &AtomicU64) {
        if matches!(self, Self::AdvanceSelection(_, epoch) if epoch != selection_epoch.load(Ordering::Acquire))
        {
            return;
        }
        self.apply(term);
    }

    fn apply(self, term: &mut Term<Listener>) {
        match self {
            Self::Scroll(delta) => term.scroll_display(Scroll::Delta(delta)),
            Self::Scrollback(action) => action.apply(term),
            Self::Bottom => {
                term.scroll_display(Scroll::Bottom);
                term.selection = None;
            }
            Self::AdvanceSelection(lines, _) => advance_selection(term, lines),
            Self::SelectAll => {
                // Полный диапазон текущей VT-сетки (включая scrollback),
                // а не только видимые строки или отдельная копия вывода.
                let mut selection = Selection::new(
                    SelectionType::Simple,
                    Point::new(term.topmost_line(), Column(0)),
                    Side::Left,
                );
                selection.update(
                    Point::new(term.bottommost_line(), term.last_column()),
                    Side::Right,
                );
                term.selection = Some(selection);
            }
            Self::Select(pos, start) => {
                let point = viewport_to_point(
                    term.grid().display_offset(),
                    Point::new(
                        pos.row.min(term.screen_lines() - 1),
                        Column(pos.column.min(term.columns() - 1)),
                    ),
                );
                let side = if pos.right_half {
                    Side::Right
                } else {
                    Side::Left
                };
                if start {
                    term.selection = Some(Selection::new(SelectionType::Simple, point, side));
                } else if let Some(selection) = &mut term.selection {
                    selection.update(point, side);
                }
            }
        }
    }
}
/// Продолжаем выделение от реальной последней точки VT после любой
/// ротации истории. IDEA ScrollType.RELATIVE: одна строка вокруг каретки
/// (для viewport меньше трёх строк оставляем точку видимой).
fn advance_selection(term: &mut Term<Listener>, lines: i32) {
    if lines == 0 || term.mode().contains(TermMode::ALT_SCREEN) {
        return;
    }
    let Some((point, side)) = term.selection.as_ref().map(Selection::endpoint) else {
        return;
    };
    let first = term.topmost_line().0;
    let last = term.bottommost_line().0;
    let target = point.line.0.saturating_add(lines).clamp(first, last);
    if target == point.line.0 {
        return;
    }
    let column = point.column.0.min(term.columns() - 1);
    let endpoint = Point::new(Line(target), Column(column));
    let offset = term.grid().display_offset() as i32;
    let rows = term.screen_lines() as i32;
    let margin = i32::from(rows >= 3);
    let top = -offset;
    let bottom = top + rows - 1;
    let new_top = if target < top + margin {
        target - margin
    } else if target > bottom - margin {
        target - (rows - 1 - margin)
    } else {
        top
    }
    .clamp(first, 0);
    term.selection
        .as_mut()
        .expect("existing selection")
        .update(endpoint, side);
    if new_top != top {
        term.scroll_display(Scroll::Delta(top - new_top));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SelectionText {
    Empty,
    Busy,
    TooLarge,
    Text(String),
}
#[derive(Default)]
struct Queue {
    view: VecDeque<ViewOp>,
    input: VecDeque<Input>,
    bytes: usize,
    size: Size,
    resize: Option<Size>,
    resizing: Option<Size>,
    saved_reflow: bool,
    stop: bool,
    terminate: bool,
}
impl Queue {
    fn request_resize(&mut self, size: Size) -> bool {
        if self.resize.or(self.resizing).unwrap_or(self.size) == size {
            return false;
        }
        self.resize = Some(size);
        true
    }

    fn take_resize(&mut self) -> Option<Size> {
        self.resizing = self.resize.take();
        self.resizing
    }

    fn push(&mut self, input: Input) -> bool {
        let len = input.len();
        if len == 0 {
            return true;
        }
        if self.stop
            || len > MAX_INPUT
            || self.bytes + len > QUEUE_LIMIT
            || self.input.len() >= COMMAND_LIMIT
        {
            return false;
        }
        self.bytes += len;
        self.input.push_back(input);
        true
    }
    fn pop(&mut self) -> Option<Input> {
        let value = self.input.pop_front()?;
        self.bytes -= value.len();
        Some(value)
    }
}

type ColorReply = (usize, Arc<dyn Fn(RGB) -> String + Send + Sync>);
struct Mailbox {
    queue: Mutex<Queue>,
    colors: Mutex<Vec<ColorReply>>,
    status: Mutex<Status>,
    metrics: metrics::Slot,
    palette: TerminalPalette,
    visible: AtomicBool,
    dirty: AtomicBool,
    overflow: AtomicBool,
    output_unavailable: AtomicBool,
    view_pending: AtomicBool,
    selection_epoch: AtomicU64,
    wake: Box<dyn Fn() + Send + Sync>,
}
impl Mailbox {
    fn changed(&self) {
        let was_dirty = self.dirty.swap(true, Ordering::AcqRel);
        if !was_dirty && self.visible.load(Ordering::Acquire) {
            (self.wake)();
        }
    }
    fn status(&self, status: Status) {
        self.publish_status(self.status.lock().unwrap(), status);
    }
    fn publish_status(&self, mut current: MutexGuard<'_, Status>, status: Status) {
        if !status.live() {
            self.metrics.set_enabled(false);
        }
        *current = status;
        drop(current);
        self.dirty.store(true, Ordering::Release);
        (self.wake)();
    }
    fn reply(&self, text: String) {
        if !self
            .queue
            .lock()
            .unwrap()
            .push(Input::Bytes(text.into_bytes()))
        {
            self.overflow.store(true, Ordering::Release);
        }
    }
}

#[derive(Clone)]
struct Listener(Arc<Mailbox>);
impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup | Event::CursorBlinkingChange | Event::MouseCursorDirty => {
                self.0.changed()
            }
            Event::PtyWrite(text) => self.0.reply(text),
            Event::TextAreaSizeRequest(format) => {
                let window = self.0.queue.lock().unwrap().size.window();
                self.0.reply(format(window))
            }
            Event::ColorRequest(index, format) => {
                let mut colors = self.0.colors.lock().unwrap();
                if colors.len() < 64 {
                    colors.push((index, format));
                }
            }
            // OSC52 программно отключён также в Config. Никогда не передаём
            // PTY доступ к clipboard/гиперссылкам/командам приложения.
            _ => {}
        }
    }
}
struct Shared {
    term: Mutex<Term<Listener>>,
    #[cfg(target_os = "linux")]
    server_process: Mutex<Option<ProcessIdentity>>,
    mail: Arc<Mailbox>,
}
impl Shared {
    fn new(
        size: Size,
        palette: TerminalPalette,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let mail = Arc::new(Mailbox {
            queue: Mutex::new(Queue {
                size,
                ..Default::default()
            }),
            colors: Default::default(),
            status: Mutex::new(Status::Starting),
            metrics: Default::default(),
            palette,
            visible: AtomicBool::new(true),
            dirty: AtomicBool::new(true),
            overflow: AtomicBool::new(false),
            output_unavailable: AtomicBool::new(false),
            view_pending: AtomicBool::new(false),
            selection_epoch: AtomicU64::new(0),
            wake: Box::new(wake),
        });
        let config = Config {
            scrolling_history: HISTORY,
            compact_history: true,
            osc52: Osc52::Disabled,
            kitty_keyboard: false,
            ..Default::default()
        };
        Arc::new(Self {
            term: Mutex::new(Term::new(config, &size, Listener(mail.clone()))),
            #[cfg(target_os = "linux")]
            server_process: Default::default(),
            mail,
        })
    }

    /// Единственный путь изменения VT-геометрии. PTY-адаптеры вызывают его
    /// после успешного нативного resize, для сохранённого Term PTY не нужен.
    fn resize_grid(&self, size: Size, saved: bool) {
        let mut term = self.term.lock().unwrap();
        term.resize(size);
        if saved {
            term.grid_mut().truncate();
        }
        let mut queue = self.mail.queue.lock().unwrap();
        queue.size = size;
        queue.resizing = None;
        drop(queue);
        drop(term);
        self.mail.changed();
    }

    fn reject_resize(&self) {
        self.mail.queue.lock().unwrap().resizing = None;
    }

    fn apply_view(&self, view: VecDeque<ViewOp>) {
        if view.is_empty() {
            return;
        }
        let mut term = self.term.lock().unwrap();
        for op in view {
            op.apply_current(&mut term, &self.mail.selection_epoch);
        }
        drop(term);
        let queue = self.mail.queue.lock().unwrap();
        if queue.view.is_empty() {
            self.mail.view_pending.store(false, Ordering::Release);
        }
        drop(queue);
        self.mail.changed();
    }

    fn finish_pty(&self, status: Status) {
        // Никакого резерва строк после завершения процесса; запрос resize,
        // пришедший до выхода, остаётся для сохранённого Term.
        if let Ok(mut term) = self.term.lock() {
            term.grid_mut().truncate();
        }
        let current = self.mail.status.lock().unwrap();
        let mut queue = self.mail.queue.lock().unwrap();
        queue.resizing = None;
        queue.view.clear();
        self.mail.view_pending.store(false, Ordering::Release);
        drop(queue);
        self.mail.publish_status(current, status);
    }

    fn start_saved_reflow(self: &Arc<Self>, queue: &mut Queue) {
        if queue.saved_reflow || queue.resize.is_none() {
            return;
        }
        queue.saved_reflow = true;
        let shared = self.clone();
        if std::thread::Builder::new()
            .name("msstudio-terminal-reflow".into())
            .spawn(move || shared.reflow_saved())
            .is_err()
        {
            // Сохраняем последнее намерение для повторной попытки при
            // следующем resize; снимок и статус завершённого PTY остаются.
            queue.saved_reflow = false;
        }
    }

    fn reflow_saved(&self) {
        loop {
            let (resize, view) = {
                let mut queue = self.mail.queue.lock().unwrap();
                if queue.resize.is_none() && queue.view.is_empty() {
                    queue.saved_reflow = false;
                    return;
                }
                (queue.take_resize(), std::mem::take(&mut queue.view))
            };
            if let Some(size) = resize {
                self.resize_grid(size, true);
            }
            self.apply_view(view);
        }
    }
}

pub struct Session {
    shared: Arc<Shared>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    signal: Option<std::os::unix::net::UnixStream>,
    #[cfg(windows)]
    signal: Option<Arc<windows::Signal>>,
    worker: Option<JoinHandle<()>>,
}
impl Session {
    pub fn start(
        program: Program,
        repository: Result<ProjectRepository, ProjectError>,
        size: Size,
        palette: TerminalPalette,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Shared::new(size, palette, wake);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let (signal, worker) = match unix::start(shared.clone(), program, repository) {
                Ok((signal, worker)) => (Some(signal), Some(worker)),
                Err(_) => {
                    shared.mail.status(Status::Failed(Failure::Worker));
                    (None, None)
                }
            };
            Self {
                shared,
                signal,
                worker,
            }
        }
        #[cfg(windows)]
        {
            let (signal, worker) = match windows::start(shared.clone(), program, repository) {
                Ok((signal, worker)) => (Some(signal), Some(worker)),
                Err(_) => {
                    shared.mail.status(Status::Failed(Failure::Worker));
                    (None, None)
                }
            };
            Self {
                shared,
                signal,
                worker,
            }
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            let _ = (program, repository);
            shared.mail.status(Status::Failed(Failure::Platform));
            Self {
                shared,
                worker: None,
            }
        }
    }
    pub fn status(&self) -> Status {
        self.shared.mail.status.lock().unwrap().clone()
    }
    /// Не один PID, а снимок собственного прямого дочернего процесса.
    /// Остановку по-прежнему выполняет владеющий процессом PTY worker.
    pub fn running_server_process(&self) -> Option<ProcessIdentity> {
        #[cfg(target_os = "linux")]
        {
            let process = *self.shared.server_process.lock().unwrap();
            process.filter(|_| self.status().accepts_input())
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    pub fn visible(&self, visible: bool) {
        let before = self.shared.mail.visible.swap(visible, Ordering::AcqRel);
        if !visible {
            self.set_metrics_enabled(false);
        } else if !before {
            self.shared.mail.dirty.store(true, Ordering::Release);
            (self.shared.mail.wake)();
        }
    }

    /// Последний снимок непосредственного серверного процесса.
    /// Возвращается только короткая копия; системных вызовов здесь нет.
    pub fn metrics(&self) -> Option<ServerMetrics> {
        self.shared.mail.metrics.snapshot()
    }

    /// Включает измерение в существующем PTY worker. Скрытие сразу
    /// отключает подписку и очищает снимок, повторный вызов не будит worker.
    pub fn set_metrics_enabled(&self, enabled: bool) {
        let status = self.shared.mail.status.lock().unwrap();
        let enabled = enabled
            && self.shared.mail.visible.load(Ordering::Acquire)
            && matches!(
                *status,
                Status::Starting | Status::Running { .. } | Status::Stopping
            );
        let changed = self.shared.mail.metrics.set_enabled(enabled);
        drop(status);
        if changed {
            self.notify();
        }
    }

    fn notify(&self) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(mut signal) = self.signal.as_ref() {
            use std::io::Write;
            let _ = signal.write(&[1]);
        }
        #[cfg(windows)]
        if let Some(signal) = &self.signal {
            signal.notify();
        }
    }
    pub fn input(&self, input: Input) -> bool {
        if !self.status().accepts_input() {
            return false;
        }
        let accepted = self.shared.mail.queue.lock().unwrap().push(input);
        if accepted {
            self.notify();
        } else {
            self.shared.mail.overflow.store(true, Ordering::Release);
            self.shared.mail.changed();
        }
        accepted
    }
    pub fn take_output_unavailable(&self) -> bool {
        self.shared
            .mail
            .output_unavailable
            .swap(false, Ordering::AcqRel)
    }
    pub fn take_overflow(&self) -> bool {
        self.shared.mail.overflow.swap(false, Ordering::AcqRel)
    }
    pub fn resize(&self, size: Size) {
        let status = self.shared.mail.status.lock().unwrap();
        let live = status.live();
        let mut queue = self.shared.mail.queue.lock().unwrap();
        let changed = queue.request_resize(size);
        drop(status);
        if changed {
            // Геометрия жеста больше не совпадает с сеткой: отвергаем
            // отложенные шаги ещё до worker reflow.
            self.cancel_selection_advance();
        }
        if !live {
            // После Exited/Failed у сетки остаётся собственный жизненный
            // цикл; pending-запрос мог быть оставлен уже завершившимся PTY.
            self.shared.start_saved_reflow(&mut queue);
        } else if changed {
            drop(queue);
            self.notify();
        }
    }
    /// Если worker разбирает очередную порцию вывода, UI не ждёт mutex:
    /// оставляет последний viewport и запрашивает следующий кадр лишь при работе.
    pub fn screen(&self, force: bool) -> Option<Screen> {
        if !force && !self.shared.mail.dirty.load(Ordering::Acquire) {
            return None;
        }
        let term = self.shared.term.try_lock().ok()?;
        self.shared.mail.dirty.store(false, Ordering::Release);
        let capture = screen::capture(&term, &self.shared.mail.palette);
        drop(term);
        Some(capture.finish())
    }
    pub fn dirty(&self) -> bool {
        self.shared.mail.dirty.load(Ordering::Acquire)
    }
    fn view(&self, op: ViewOp) {
        let status = self.shared.mail.status.lock().unwrap();
        let live = status.live();
        let mut queue = self.shared.mail.queue.lock().unwrap();
        drop(status);
        if live || queue.saved_reflow {
            let room = queue.view.len() < 64;
            self.shared.mail.view_pending.store(true, Ordering::Release);
            match (queue.view.back_mut(), op) {
                (Some(ViewOp::Scroll(old)), ViewOp::Scroll(new)) if same_direction(*old, new) => {
                    *old = old.saturating_add(new)
                }
                (Some(ViewOp::Scrollback(old)), ViewOp::Scrollback(new))
                    if old.absolute() && new.absolute() =>
                {
                    *old = new
                }
                (
                    Some(ViewOp::Scrollback(ScrollbackAction::Lines(old))),
                    ViewOp::Scrollback(ScrollbackAction::Lines(new)),
                ) if same_direction(*old, new) => *old = old.saturating_add(new),
                (Some(ViewOp::Select(old, false)), ViewOp::Select(new, false)) => *old = new,
                _ if room => queue.view.push_back(op),
                _ => {
                    self.shared.mail.overflow.store(true, Ordering::Release);
                }
            }
            drop(queue);
            if live {
                self.notify();
            }
        } else {
            drop(queue);
            if let Ok(mut term) = self.shared.term.try_lock() {
                self.shared.mail.queue.lock().unwrap().view.clear();
                self.shared
                    .mail
                    .view_pending
                    .store(false, Ordering::Release);
                op.apply_current(&mut term, &self.shared.mail.selection_epoch);
                self.shared.mail.changed();
            }
        }
    }
    pub fn scroll(&self, delta: i32) {
        self.view(ViewOp::Scroll(delta));
    }
    pub fn bottom(&self) {
        self.view(ViewOp::Bottom);
    }
    pub fn scrollback(&self, action: ScrollbackAction) {
        self.view(ViewOp::Scrollback(action));
    }
    pub fn select(&self, pos: CellPosition, start: bool) {
        self.view(ViewOp::Select(pos, start));
    }
    pub fn select_all(&self) {
        self.cancel_selection_advance();
        self.view(ViewOp::SelectAll);
    }
    /// Двигает активный конец локального выделения в истории; не посылает
    /// клавиши, mouse-report или какие-либо другие байты в PTY.
    pub fn advance_selection(&self, lines: i32) {
        if lines != 0 {
            self.view(ViewOp::AdvanceSelection(
                lines,
                self.shared.mail.selection_epoch.load(Ordering::Acquire),
            ));
        }
    }
    /// Не удаляем другие view-операции и не меняем их порядок. Уже
    /// поставленные в очередь шаги от прежнего захвата становятся no-op.
    pub fn cancel_selection_advance(&self) {
        self.shared
            .mail
            .selection_epoch
            .fetch_add(1, Ordering::AcqRel);
    }
    pub fn selection(&self) -> SelectionText {
        let Ok(term) = self.shared.term.try_lock() else {
            return SelectionText::Busy;
        };
        if self.shared.mail.view_pending.load(Ordering::Acquire) {
            return SelectionText::Busy;
        }
        match term.selection_to_string_limited(MAX_INPUT) {
            Err(_) => SelectionText::TooLarge,
            Ok(Some(text)) if !text.is_empty() => SelectionText::Text(text),
            Ok(_) => SelectionText::Empty,
        }
    }
    /// Просит принадлежащий нам дочерний процесс завершиться штатно,
    /// не закрывает PTY и не подменяет текст, уже набранный в консоли.
    pub fn terminate(&self) -> bool {
        let mut status = self.shared.mail.status.lock().unwrap();
        if !matches!(*status, Status::Running { .. }) {
            return false;
        }
        *status = Status::Stopping;
        drop(status);
        self.shared.mail.queue.lock().unwrap().terminate = true;
        (self.shared.mail.wake)();
        self.notify();
        true
    }

    pub fn stop(&self) {
        self.close_if(Status::live);
    }

    /// Повторное, явно подтверждённое завершение уже останавливаемого сеанса.
    /// Повторная проверка атомарна: не закрываем процесс, если штатный запрос
    /// завершился или был отклонён, пока пользователь видел подтверждение.
    pub fn force_stop(&self) -> bool {
        self.close_if(|status| *status == Status::Stopping)
    }

    fn close_if(&self, eligible: impl FnOnce(&Status) -> bool) -> bool {
        let mut status = self.shared.mail.status.lock().unwrap();
        if !eligible(&status) || *status == Status::Closing {
            return false;
        }
        *status = Status::Closing;
        self.shared.mail.metrics.set_enabled(false);
        drop(status);
        self.shared.mail.queue.lock().unwrap().stop = true;
        (self.shared.mail.wake)();
        self.notify();
        true
    }
    pub fn worker_done(&self) -> bool {
        self.worker
            .as_ref()
            .is_none_or(|worker| worker.is_finished())
    }
    pub fn worker_joined(&self) -> bool {
        self.worker.is_none()
    }
    pub fn finished(&mut self) -> bool {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
            && self.worker.take().unwrap().join().is_err()
        {
            self.shared.mail.status(Status::Failed(Failure::Worker));
        }
        self.worker.is_none()
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        // Уже запущенный reflow закончит одну текущую операцию, не будит
        // UI после закрытия вкладки и не обрабатывает оставшиеся запросы.
        self.shared.mail.visible.store(false, Ordering::Release);
        {
            let mut queue = self.shared.mail.queue.lock().unwrap();
            if queue.saved_reflow {
                queue.resize = None;
                queue.view.clear();
            }
        }
        self.stop();
        // Нормальное закрытие в UI асинхронно дожидается worker. При teardown
        // также даём owned child время завершиться и быть reap, без вечного join.
        if let Some(worker) = self.worker.take() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !worker.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(test)]
mod tests;
