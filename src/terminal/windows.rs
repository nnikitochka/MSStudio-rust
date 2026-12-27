//! Windows ConPTY sessions. UI, read drain and input writer are independent;
//! idle sessions wait on events/handles rather than polling the renderer.
use super::ingress::{OscGuard, parse};
use super::*;
use alacritty_terminal::vte::ansi::Processor;
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::OwnedHandle,
    ptr::null,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    },
};

mod launch;
mod pty;
use pty::{Console, Process, raw};

pub(super) struct Signal(OwnedHandle);
impl Signal {
    fn new() -> io::Result<Self> {
        // Auto-reset event coalesces queued requests without an unbounded wake queue.
        Ok(Self(pty::owned(unsafe {
            CreateEventW(null(), 0, 0, null())
        })?))
    }
    fn handle(&self) -> HANDLE {
        raw(&self.0)
    }
    pub(super) fn notify(&self) {
        unsafe {
            SetEvent(self.handle());
        }
    }
}

pub(super) fn start(
    shared: Arc<Shared>,
    program: Program,
    repository: Result<ProjectRepository, ProjectError>,
) -> io::Result<(Arc<Signal>, JoinHandle<()>)> {
    let signal = Arc::new(Signal::new()?);
    let control = signal.clone();
    let worker = std::thread::Builder::new()
        .name("msstudio-conpty".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let prepared = launch::Prepared::new(program, repository)?;
                let (label, path, core_kind) =
                    (prepared.label(), prepared.path(), prepared.core_kind());
                run_command(shared.clone(), control, label, path, core_kind, |console| {
                    prepared.spawn(console)
                })
            }));
            let status = match result {
                Ok(Ok(code)) => Status::Exited(code),
                Ok(Err(failure)) => Status::Failed(failure),
                Err(_) => Status::Failed(Failure::Worker),
            };
            if let Ok(mut term) = shared.term.lock() {
                term.grid_mut().truncate();
            }
            shared.mail.queue.lock().unwrap().view.clear();
            shared.mail.view_pending.store(false, Ordering::Release);
            shared.mail.status(status);
        })?;
    Ok((signal, worker))
}

struct Ingress {
    parser: Processor,
    guard: OscGuard,
    reserve: HistoryReserve,
}
impl Default for Ingress {
    fn default() -> Self {
        Self {
            parser: Processor::new(),
            guard: OscGuard::default(),
            reserve: HistoryReserve::default(),
        }
    }
}
struct Port {
    control: Arc<Signal>,
    writer_ready: Signal,
    closing: AtomicBool,
    writer_done: AtomicBool,
    failure: Mutex<Option<Failure>>,
    interrupt_failed: AtomicBool,
    ingress: Mutex<Ingress>,
}
impl Port {
    fn report_failure(&self, failure: Failure) {
        *self.failure.lock().unwrap() = Some(failure);
        self.control.notify();
    }
    fn timeout(&self, metrics_deadline: Option<Instant>) -> u32 {
        let parser_deadline = self
            .ingress
            .lock()
            .unwrap()
            .parser
            .sync_timeout()
            .sync_timeout();
        metrics::timeout_millis(
            metrics::earliest(parser_deadline, metrics_deadline),
            Instant::now(),
            INFINITE - 1,
        )
        .unwrap_or(INFINITE)
    }
}
fn unavailable(shared: &Shared) {
    shared
        .mail
        .output_unavailable
        .store(true, Ordering::Release);
    (shared.mail.wake)();
}

// ReadFile and WriteFile are deliberately on separate threads. ConPTY's
// synchronous pipes can block in either direction, especially while closing.
// Direct bounded chunks avoid a second transcript queue and backpressure the
// producer rather than allocate unbounded history while the UI is hidden.
fn read_output(
    shared: Arc<Shared>,
    port: Arc<Port>,
    mut pipe: File,
    core_kind: Option<ServerCoreKind>,
) {
    let server = core_kind.is_some();
    let mut observer = core_kind.map(metrics::PortObserver::new);
    let mut buffer = [0; 16 * 1024];
    let mut render = true;
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) if render => {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut ingress = port.ingress.lock().unwrap();
                    let Ingress {
                        parser,
                        guard,
                        reserve,
                    } = &mut *ingress;
                    parse(&shared, parser, guard, reserve, &buffer[..n])
                }))
                .unwrap_or(Err(Failure::Worker));
                if let Err(failure) = result {
                    if !server {
                        port.report_failure(failure);
                    }
                    // Keep the output pipe drained even after an invalid ANSI
                    // sequence, to allow a server to shut down normally.
                    render = false;
                    unavailable(&shared);
                }
                if render
                    && shared
                        .mail
                        .metrics
                        .observe_port(&mut observer, &buffer[..n])
                {
                    (shared.mail.wake)();
                }
                port.control.notify();
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                if error.kind() != io::ErrorKind::BrokenPipe
                    && !server
                    && !port.closing.load(Ordering::Acquire)
                {
                    port.report_failure(Failure::Pty);
                }
                break;
            }
        }
    }
    if !port.closing.load(Ordering::Acquire) {
        unavailable(&shared);
    }
    port.control.notify();
}
fn write_input(shared: Arc<Shared>, port: Arc<Port>, mut pipe: File) {
    let mut interrupted = false;
    let mut failed = false;
    'write: loop {
        if port.closing.load(Ordering::Acquire) {
            break;
        }
        let (stop, terminate, input) = {
            let mut queue = shared.mail.queue.lock().unwrap();
            let terminate = std::mem::take(&mut queue.terminate);
            let input = if queue.stop || terminate {
                None
            } else {
                queue.pop()
            };
            (queue.stop, terminate, input)
        };
        if stop {
            break;
        }
        interrupted = terminate;
        let bytes = if terminate {
            // Ctrl+C in the private ConPTY, not a line of injected text;
            // normal console input processing delivers an interrupt to Java.
            // No timer forcibly terminates the JVM after this request.
            vec![0x03]
        } else if let Some(input) = input {
            input.encode(*shared.term.lock().unwrap().mode())
        } else {
            if unsafe { WaitForSingleObject(port.writer_ready.handle(), INFINITE) } != WAIT_OBJECT_0
            {
                failed = true;
                break;
            }
            continue;
        };
        // A single queued input is at most 64 KiB. No further dequeue occurs
        // while the pipe blocks; close/job release unblocks the pending write.
        let mut pending = bytes.as_slice();
        while !pending.is_empty() {
            if port.closing.load(Ordering::Acquire) {
                break 'write;
            }
            match pipe.write(pending) {
                Ok(n) if n > 0 => pending = &pending[n..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                _ => {
                    failed = true;
                    break 'write;
                }
            }
        }
    }
    port.writer_done.store(true, Ordering::Release);
    if failed && !port.closing.load(Ordering::Acquire) {
        if interrupted {
            port.interrupt_failed.store(true, Ordering::Release);
        }
        unavailable(&shared);
        port.control.notify();
    }
}
struct Pty {
    console: Option<Console>,
    process: Option<Process>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    port: Arc<Port>,
}
impl Pty {
    fn open(
        shared: Arc<Shared>,
        control: Arc<Signal>,
        size: Size,
        core_kind: Option<ServerCoreKind>,
    ) -> Result<Self, Failure> {
        let port = Arc::new(Port {
            control,
            writer_ready: Signal::new().map_err(|_| Failure::Pty)?,
            closing: AtomicBool::new(false),
            writer_done: AtomicBool::new(false),
            failure: Mutex::new(None),
            interrupt_failed: AtomicBool::new(false),
            ingress: Mutex::new(Ingress::default()),
        });
        let (console, output, input) = Console::open(size)?;
        let mut pty = Self {
            console: Some(console),
            process: None,
            reader: None,
            writer: None,
            port,
        };
        let reader_shared = shared.clone();
        let reader_port = pty.port.clone();
        pty.reader = Some(
            std::thread::Builder::new()
                .name("msstudio-conpty-read".into())
                .spawn(move || read_output(reader_shared, reader_port, output, core_kind))
                .map_err(|_| Failure::Worker)?,
        );
        let writer_port = pty.port.clone();
        pty.writer = Some(
            std::thread::Builder::new()
                .name("msstudio-conpty-write".into())
                .spawn(move || write_input(shared, writer_port, input))
                .map_err(|_| Failure::Worker)?,
        );
        Ok(pty)
    }
    fn console(&self) -> &Console {
        self.console.as_ref().expect("own console")
    }
    fn process(&self) -> &Process {
        self.process.as_ref().expect("own child")
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        self.port.closing.store(true, Ordering::Release);
        self.port.writer_ready.notify();
        // Exited child or explicit session close only. Kill owned descendants
        // that might otherwise retain a console; never escalate a normal Stop.
        drop(self.process.take());
        // Keep the reader running throughout ClosePseudoConsole flush; a
        // blocked writer also unblocks once the pseudoconsole closes its input.
        drop(self.console.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}
fn reset_stop(shared: &Shared, label: &Arc<str>, path: &Arc<PathBuf>) {
    let mut status = shared.mail.status.lock().unwrap();
    if *status == Status::Stopping {
        *status = Status::Running {
            shell: label.clone(),
            directory: path.clone(),
        };
        drop(status);
        (shared.mail.wake)();
    }
}
fn run_command(
    shared: Arc<Shared>,
    control: Arc<Signal>,
    label: Arc<str>,
    path: Arc<PathBuf>,
    core_kind: Option<ServerCoreKind>,
    spawn: impl FnOnce(&Console) -> Result<Process, Failure>,
) -> Result<Option<i32>, Failure> {
    if shared.mail.queue.lock().unwrap().stop {
        return Ok(None);
    }
    let size = *shared.mail.size.lock().unwrap();
    let server = core_kind.is_some();
    let mut pty = Pty::open(shared.clone(), control, size, core_kind)?;
    if shared.mail.queue.lock().unwrap().stop {
        return Ok(None);
    }
    pty.process = Some(spawn(pty.console())?);
    let mut server_metrics = server.then(|| {
        (
            metrics::Sampler::new(Instant::now()),
            metrics::HeapProbe::new(pty.process().id()),
        )
    });
    {
        let mut status = shared.mail.status.lock().unwrap();
        if *status == Status::Starting {
            *status = Status::Running {
                shell: label.clone(),
                directory: path.clone(),
            };
        }
    }
    (shared.mail.wake)();
    let port = pty.port.clone();
    let handles = [pty.process().handle(), port.control.handle()];
    let code = loop {
        let (stop, resize, view, write, failed_interrupt) = {
            let mut queue = shared.mail.queue.lock().unwrap();
            let failed_interrupt = if port.writer_done.load(Ordering::Acquire) {
                queue.input.clear();
                queue.bytes = 0;
                std::mem::take(&mut queue.terminate)
            } else {
                false
            };
            (
                queue.stop,
                queue.resize.take(),
                std::mem::take(&mut queue.view),
                queue.terminate || !queue.input.is_empty(),
                failed_interrupt,
            )
        };
        if stop {
            break None;
        }
        if let Some(failure) = port.failure.lock().unwrap().take() {
            return Err(failure);
        }
        if failed_interrupt || port.interrupt_failed.swap(false, Ordering::AcqRel) {
            reset_stop(&shared, &label, &path);
        }
        if write {
            port.writer_ready.notify();
        }
        if let Some(size) = resize {
            if pty.console().resize(size) {
                let mut ingress = port.ingress.lock().unwrap();
                *shared.mail.size.lock().unwrap() = size;
                shared.term.lock().unwrap().resize(size);
                ingress.reserve.resized();
                shared.mail.changed();
            } else if server {
                unavailable(&shared);
            } else {
                return Err(Failure::Pty);
            }
        }
        if !view.is_empty() {
            let mut term = shared.term.lock().unwrap();
            for op in view {
                op.apply_current(&mut term, &shared.mail.selection_epoch);
            }
            drop(term);
            let queue = shared.mail.queue.lock().unwrap();
            if queue.view.is_empty() {
                shared.mail.view_pending.store(false, Ordering::Release);
            }
            drop(queue);
            shared.mail.changed();
        }
        if let Some((sampler, heap)) = &mut server_metrics
            && sampler.sample(&shared.mail.metrics, Instant::now(), || {
                let mut raw = pty.process().read_metrics();
                raw.heap_max_bytes = heap.read_max(pty.process().id());
                raw
            })
        {
            (shared.mail.wake)();
        }
        let deadline = server_metrics
            .as_ref()
            .and_then(|(sampler, _)| sampler.deadline());
        let result = unsafe {
            WaitForMultipleObjects(
                handles.len() as u32,
                handles.as_ptr(),
                0,
                port.timeout(deadline),
            )
        };
        match result {
            WAIT_OBJECT_0 => {
                shared.mail.metrics.set_enabled(false);
                break pty.process().exit_code();
            }
            value if value == WAIT_OBJECT_0 + 1 => {}
            WAIT_TIMEOUT => {
                let mut ingress = port.ingress.lock().unwrap();
                // A new sync section may have changed the deadline during the wait.
                if ingress
                    .parser
                    .sync_timeout()
                    .sync_timeout()
                    .is_some_and(|deadline| deadline <= Instant::now())
                {
                    ingress.parser.stop_sync(&mut *shared.term.lock().unwrap());
                    shared.mail.changed();
                }
            }
            _ => return Err(Failure::Pty),
        }
    };
    drop(pty); // drain buffered final output, reap and join both pipe threads
    let mut ingress = port.ingress.lock().unwrap();
    ingress.parser.stop_sync(&mut *shared.term.lock().unwrap());
    shared.mail.changed();
    Ok(code)
}

#[cfg(test)]
mod tests;
