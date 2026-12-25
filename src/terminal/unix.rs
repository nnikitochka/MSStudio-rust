//! POSIX PTY adapter. Alacritty's standalone tty ignores failed chdir and
//! its event loop has an unbounded write queue; embedded UI needs explicit
//! failures, bounded backpressure, and reaping owned child away from render.
use super::*;
use crate::project_files::safe_open::open_registered_root;
use alacritty_terminal::vte::ansi::Processor;
use rustix_openpty::{
    openpty,
    rustix::termios::{InputModes, OptionalActions, Winsize, tcgetattr, tcsetattr},
};
use std::{
    env,
    ffi::CStr,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{ffi::OsStrExt, fs::PermissionsExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub(super) fn start(
    shared: Arc<Shared>,
    program: Program,
    repository: Result<ProjectRepository, ProjectError>,
) -> io::Result<(UnixStream, JoinHandle<()>)> {
    let (wake, reader) = UnixStream::pair()?;
    wake.set_nonblocking(true)?;
    reader.set_nonblocking(true)?;
    let worker = std::thread::Builder::new()
        .name("msstudio-terminal-pty".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(&shared, reader, program, repository)
            }));
            let status = match result {
                Ok(Ok(code)) => Status::Exited(code),
                Ok(Err(failure)) => Status::Failed(failure),
                Err(_) => Status::Failed(Failure::Worker),
            };
            // The final viewport and all logical history remain inspectable,
            // but no row reserve is needed after the worker finishes.
            if let Ok(mut term) = shared.term.lock() {
                term.grid_mut().truncate();
            }
            shared.mail.queue.lock().unwrap().view.clear();
            shared.mail.view_pending.store(false, Ordering::Release);
            shared.mail.status(status);
        })?;
    Ok((wake, worker))
}

fn account() -> Option<(PathBuf, PathBuf)> {
    // getpwuid_r, not a process or shell command; copy bounded records before return.
    let mut buffer = vec![0u8; 64 * 1024];
    let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    // SAFETY: all buffers live through libc call, checked result before dereferencing.
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut result,
        ) != 0
            || result.is_null()
        {
            return None;
        }
        let record = record.assume_init();
        let path = |ptr: *const libc::c_char| -> Option<PathBuf> {
            if ptr.is_null() {
                None
            } else {
                Some(PathBuf::from(std::ffi::OsStr::from_bytes(
                    CStr::from_ptr(ptr).to_bytes(),
                )))
            }
        };
        Some((path(record.pw_shell)?, path(record.pw_dir)?))
    }
}
pub(super) fn executable(path: &Path) -> bool {
    path.is_absolute()
        && fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
fn shell() -> Result<PathBuf, Failure> {
    env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| executable(p))
        .or_else(|| account().map(|(shell, _)| shell).filter(|p| executable(p)))
        .or_else(|| executable(Path::new("/bin/sh")).then(|| PathBuf::from("/bin/sh")))
        .ok_or(Failure::Shell)
}
fn cwd(
    directory: Directory,
    repository: Result<ProjectRepository, ProjectError>,
) -> Result<(OwnedFd, PathBuf), Failure> {
    match directory {
        Directory::Unavailable => Err(Failure::Directory),
        Directory::Home => {
            let home = env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| account().map(|(_, home)| home))
                .ok_or(Failure::Directory)?;
            let path = fs::canonicalize(home).map_err(|_| Failure::Directory)?;
            Ok((
                open_registered_root(&path).map_err(|_| Failure::Directory)?,
                path,
            ))
        }
        Directory::Assembly { project, binding } => repository
            .map_err(|_| Failure::Directory)?
            .with_project(&project, |project| {
                project.check_binding(&binding)?;
                let root = project
                    .roots()
                    .iter()
                    .find(|r| r.id() == binding.id())
                    .ok_or(ProjectError::RootNotFound)?;
                let path = root.path().to_owned();
                // Взять точный каталог под общей блокировкой: fchdir в child
                // не перепривяжется к подменённому pathname и ошибка не игнорируется.
                let fd = open_registered_root(&path)
                    .map_err(|e| ProjectError::RootUnavailable(e.kind()))?;
                Ok((fd, path))
            })
            .map_err(|_| Failure::Directory),
    }
}

struct SignalRegistration(signal_hook::SigId);
impl Drop for SignalRegistration {
    fn drop(&mut self) {
        signal_hook::low_level::unregister(self.0);
    }
}

struct Pty {
    master: Option<File>,
    child: Child,
    reaped: bool,
}
impl Pty {
    fn master(&mut self) -> &mut File {
        self.master.as_mut().expect("live master")
    }
    fn terminate(&self) -> bool {
        // PID не переиспользуется до reap; шлём только своему Java child.
        let pid = self.child.id() as libc::pid_t;
        !self.reaped && pid > 1 && unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
    }
    fn wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        self.reaped |= status.is_some();
        Ok(status)
    }
    fn resize(&mut self, size: Size) -> io::Result<()> {
        let ws = libc::winsize {
            ws_row: size.rows,
            ws_col: size.columns,
            ws_xpixel: size.columns.saturating_mul(size.cell_width),
            ws_ypixel: size.rows.saturating_mul(size.cell_height),
        };
        // SAFETY: live PTY fd, valid winsize for ioctl.
        if unsafe { libc::ioctl(self.master().as_raw_fd(), libc::TIOCSWINSZ as _, &ws) } == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn shutdown(&mut self) {
        if !self.reaped {
            let pid = self.child.id() as libc::pid_t;
            // The unreaped direct child PID cannot be reused. Let the kernel
            // hang up the actual foreground process group on master close;
            // don't signal groups discovered via a racy numeric PID lookup.
            if pid > 1 {
                unsafe {
                    let _ = libc::kill(pid, libc::SIGHUP);
                }
            }
        }
        // Master close is the normal controlling-tty hangup, including the foreground TUI.
        self.master.take();
        if self.reaped {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(350);
        while Instant::now() < deadline {
            if self.wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Direct Child::kill/wait only; do not signal reusable IDs after reap.
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn launch(mut command: Command, cwd: OwnedFd, size: Size) -> io::Result<Pty> {
    let winsize = Winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: size.columns.saturating_mul(size.cell_width),
        ws_ypixel: size.rows.saturating_mul(size.cell_height),
    };
    let pty = openpty(None, Some(&winsize)).map_err(io::Error::from)?;
    if let Ok(mut attributes) = tcgetattr(&pty.user) {
        attributes.input_modes.set(InputModes::IUTF8, true);
        let _ = tcsetattr(&pty.user, OptionalActions::Now, &attributes);
    }
    let master = File::from(pty.controller);
    let slave = File::from(pty.user);
    let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
    if flags == -1
        || unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
    {
        return Err(io::Error::last_os_error());
    }
    command
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    command
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    // SAFETY: in the child before exec use only async-signal-safe POSIX
    // syscalls (no allocation, locks, I/O logging, shell source or app code).
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1
                || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) == -1
                || libc::fchdir(cwd.as_raw_fd()) == -1
            {
                return Err(io::Error::last_os_error());
            }
            for sig in [
                libc::SIGCHLD,
                libc::SIGHUP,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTERM,
                libc::SIGALRM,
                libc::SIGPIPE,
                libc::SIGTSTP,
                libc::SIGTTIN,
                libc::SIGTTOU,
            ] {
                libc::signal(sig, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    Ok(Pty {
        master: Some(master),
        child,
        reaped: false,
    })
}

fn run(
    shared: &Shared,
    control: UnixStream,
    program: Program,
    repository: Result<ProjectRepository, ProjectError>,
) -> Result<Option<i32>, Failure> {
    match program {
        Program::Shell(directory) => {
            let (cwd, path) = cwd(directory, repository)?;
            let shell = shell()?;
            let mut command = Command::new(&shell);
            // Обычная интерактивная оболочка без внедрённых команд.
            command.env("SHELL", &shell);
            run_command(shared, control, command, cwd, path, false, spawn_pty)
        }
        Program::Server(target) => {
            let repository = repository.map_err(|_| Failure::Directory)?;
            let (cwd, path) = cwd(
                Directory::Assembly {
                    project: target.project(),
                    binding: target.binding().clone(),
                },
                Ok(repository.clone()),
            )?;
            let (command, version, java_version) = super::java::command(&target, &cwd, &path)?;
            run_command(
                shared,
                control,
                command,
                cwd,
                path,
                true,
                |command, cwd, size| {
                    // Проверка ZIP не удерживает каталог. При коротком spawn
                    // снова проверяем сохранённую привязку и закреплённый inode.
                    repository
                        .with_project(&target.project(), |project| {
                            use rustix::fs::fstat;
                            project.check_binding(target.binding())?;
                            if project
                                .check_run_settings(target.binding(), target.settings())
                                .is_err()
                            {
                                return Ok(Err(Failure::ServerSettings));
                            }
                            let current = open_registered_root(target.binding().path())?;
                            let a = fstat(&current).map_err(io::Error::from)?;
                            let b = fstat(&cwd).map_err(io::Error::from)?;
                            Ok(if a.st_dev != b.st_dev || a.st_ino != b.st_ino {
                                Err(Failure::Directory)
                            } else if !super::java::same_java(&command, &java_version) {
                                Err(Failure::Java)
                            } else if !super::java::same_jar(&cwd, &target, &version) {
                                Err(Failure::ServerJar)
                            } else {
                                spawn_pty(command, cwd, size)
                            })
                        })
                        .map_err(|_| Failure::Directory)?
                },
            )
        }
    }
}

fn spawn_pty(command: Command, cwd: OwnedFd, size: Size) -> Result<Pty, Failure> {
    launch(command, cwd, size).map_err(|_| Failure::Pty)
}

fn run_command(
    shared: &Shared,
    mut control: UnixStream,
    command: Command,
    cwd: OwnedFd,
    path: PathBuf,
    server: bool,
    spawn: impl FnOnce(Command, OwnedFd, Size) -> Result<Pty, Failure>,
) -> Result<Option<i32>, Failure> {
    if shared.mail.queue.lock().unwrap().stop {
        return Ok(None);
    }
    let label: Arc<str> = command.get_program().to_string_lossy().into_owned().into();
    let path = Arc::new(path);
    let size = *shared.mail.size.lock().unwrap();
    let (sig_write, mut sig_read) = UnixStream::pair().map_err(|_| Failure::Pty)?;
    sig_read.set_nonblocking(true).map_err(|_| Failure::Pty)?;
    // register before child spawn so even immediate exit is observed.
    let _registration = SignalRegistration(
        signal_hook::low_level::pipe::register(libc::SIGCHLD, sig_write)
            .map_err(|_| Failure::Pty)?,
    );
    let mut pty = spawn(command, cwd, size)?;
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
    let mut parser: Processor = Processor::new();
    let mut buffer = [0; 16 * 1024];
    let mut ingress = OscGuard::default();
    let mut history_reserve = HistoryReserve::default();
    let mut pending = Vec::new();
    let mut written = 0;
    let mut tty_open = true;
    let mut render_output = true;
    loop {
        let (stop, terminate, resize, view) = {
            let mut q = shared.mail.queue.lock().unwrap();
            (
                q.stop,
                std::mem::take(&mut q.terminate),
                q.resize.take(),
                std::mem::take(&mut q.view),
            )
        };
        if stop {
            pty.shutdown();
            return Ok(None);
        }
        if terminate && !pty.terminate() {
            // Выход мог совпасть с запросом. Обычный SIGCHLD всё равно
            // установит Exited; при отказе не закрываем процесс насильно.
            let mut status = shared.mail.status.lock().unwrap();
            if *status == Status::Stopping {
                *status = Status::Running {
                    shell: label.clone(),
                    directory: path.clone(),
                };
            }
            drop(status);
            (shared.mail.wake)();
        }
        if let Some(size) = resize
            && tty_open
        {
            if pty.resize(size).is_err() {
                if !server {
                    return Err(Failure::Pty);
                }
                shared
                    .mail
                    .output_unavailable
                    .store(true, Ordering::Release);
                (shared.mail.wake)();
            } else {
                *shared.mail.size.lock().unwrap() = size;
                shared.term.lock().unwrap().resize(size);
                history_reserve.resized();
                shared.mail.changed();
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
        if !tty_open {
            let mut queue = shared.mail.queue.lock().unwrap();
            queue.input.clear();
            queue.bytes = 0;
        } else if written == pending.len() {
            pending.clear();
            written = 0;
            while pending.is_empty() {
                let input = shared.mail.queue.lock().unwrap().pop();
                let Some(input) = input else {
                    break;
                };
                let mode = *shared.term.lock().unwrap().mode();
                pending = input.encode(mode);
            }
        }
        // Linux/macOS both support poll; control socket coalesces writes/resizes,
        // SIGCHLD wakes reaping even if a descendant still holds the slave fd.
        let mut fds = [
            libc::pollfd {
                fd: if tty_open {
                    pty.master().as_raw_fd()
                } else {
                    -1
                },
                events: libc::POLLIN
                    | if written < pending.len() {
                        libc::POLLOUT
                    } else {
                        0
                    },
                revents: 0,
            },
            libc::pollfd {
                fd: control.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: sig_read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let timeout = parser
            .sync_timeout()
            .sync_timeout()
            .map(|t| {
                t.saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as i32
            })
            .unwrap_or(-1);
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(Failure::Pty);
        }
        if ready == 0 {
            parser.stop_sync(&mut *shared.term.lock().unwrap());
            shared.mail.changed();
            continue;
        }
        if fds[1].revents != 0 {
            drain_signal(&mut control);
        }
        if fds[2].revents != 0 {
            drain_signal(&mut sig_read);
        }
        let mut hung_up = false;
        if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            match pty.master().read(&mut buffer) {
                Ok(n) if n > 0 => {
                    if render_output
                        && let Err(failure) = parse(
                            shared,
                            &mut parser,
                            &mut ingress,
                            &mut history_reserve,
                            &buffer[..n],
                        )
                    {
                        if !server {
                            return Err(failure);
                        }
                        // Не останавливаем JVM из-за неподходящего вывода.
                        // Освобождаем kernel PTY drain без передачи в эмулятор.
                        render_output = false;
                        shared
                            .mail
                            .output_unavailable
                            .store(true, Ordering::Release);
                        (shared.mail.wake)();
                    }
                }
                Ok(_) => hung_up = true,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) if e.raw_os_error() == Some(libc::EIO) => hung_up = true,
                Err(_) if server => hung_up = true,
                Err(_) => return Err(Failure::Pty),
            }
        }
        if let Some(status) = pty.wait().map_err(|_| Failure::Pty)? {
            // Preserve the tail already buffered by the kernel without waiting
            // on a descendant keeping the slave open after the shell exits.
            for _ in (0..64).take_while(|_| render_output && tty_open) {
                match pty.master().read(&mut buffer) {
                    Ok(n) if n > 0 => parse(
                        shared,
                        &mut parser,
                        &mut ingress,
                        &mut history_reserve,
                        &buffer[..n],
                    )?,
                    _ => break,
                }
            }
            parser.stop_sync(&mut *shared.term.lock().unwrap());
            shared.mail.changed();
            return Ok(status.code());
        }
        if hung_up {
            if server {
                // Последний slave может исчезнуть до окончания Java
                // shutdown hooks. Ждём SIGCHLD или управляющий запрос,
                // не опрашивая POLLHUP и не убивая сервер по таймауту.
                tty_open = false;
                shared
                    .mail
                    .output_unavailable
                    .store(true, Ordering::Release);
                (shared.mail.wake)();
                continue;
            }
            // Master reports EIO before SIGCHLD when the last slave closes.
            // Briefly await the owned direct child to preserve its real exit code.
            let deadline = Instant::now() + Duration::from_millis(150);
            while Instant::now() < deadline {
                if let Some(status) = pty.wait().map_err(|_| Failure::Pty)? {
                    shared.mail.changed();
                    return Ok(status.code());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            pty.shutdown();
            return Ok(None);
        }
        if fds[0].revents & libc::POLLOUT != 0 && written < pending.len() {
            match pty.master().write(&pending[written..]) {
                Ok(n) => written += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) if server => {
                    tty_open = false;
                    shared
                        .mail
                        .output_unavailable
                        .store(true, Ordering::Release);
                    (shared.mail.wake)();
                }
                Err(_) => return Err(Failure::Pty),
            }
        }
    }
}
fn drain_signal(stream: &mut UnixStream) {
    let mut buf = [0; 1024];
    while matches!(stream.read(&mut buf),Ok(n) if n>0) {}
}

const OSC_LIMIT: usize = 16 * 1024;
#[derive(Default)]
struct OscGuard {
    escape: bool,
    osc: Option<usize>,
}
impl OscGuard {
    fn check(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        for &byte in bytes {
            if let Some(n) = &mut self.osc {
                if matches!(byte, 0x07 | 0x18 | 0x1a | 0x1b) {
                    self.osc = None;
                    self.escape = byte == 0x1b;
                } else {
                    *n += 1;
                    if *n > OSC_LIMIT {
                        return Err(Failure::OutputLimit);
                    }
                }
            } else if self.escape && byte == b']' {
                self.osc = Some(0);
                self.escape = false;
            } else if self.escape && matches!(byte,0x00..=0x17|0x19|0x1c..=0x1f|0x7f..=0xff) {
                // VTE remains in Escape across ignored/executed control bytes.
            } else {
                self.escape = byte == 0x1b;
            }
        }
        Ok(())
    }
}
fn parse(
    shared: &Shared,
    parser: &mut Processor,
    guard: &mut OscGuard,
    reserve: &mut HistoryReserve,
    bytes: &[u8],
) -> Result<(), Failure> {
    guard.check(bytes)?;
    let mut term = shared.term.lock().unwrap();
    parser.advance(&mut *term, bytes);
    reserve.trim_full(&mut term);
    // Cheap guard for pathological repeated combining marks at the active cell;
    // upstream per-cell storage otherwise grows without a bound. Not a complete
    // byte bound against arbitrary distributed escape sequences/combining data.
    let mut point = term.grid().cursor.point;
    if !term.grid().cursor.input_needs_wrap {
        point.column.0 = point.column.0.saturating_sub(1);
    }
    if term.grid()[point].flags.contains(Flags::WIDE_CHAR_SPACER) {
        point.column.0 = point.column.0.saturating_sub(1);
    }
    if term.grid()[point]
        .zerowidth()
        .is_some_and(|z| z.len() > 128)
    {
        return Err(Failure::OutputLimit);
    }
    let mut requests = shared.mail.colors.lock().unwrap();
    for (index, format) in requests.drain(..) {
        shared.mail.reply(format(screen::indexed(
            &shared.mail.palette,
            term.colors(),
            index,
        )));
    }
    drop(requests);
    drop(term);
    shared.mail.changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn synthetic_dir() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "msstudio-pty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        p
    }
    #[test]
    fn real_pty_reports_size_cwd_and_final_output_tail() {
        let path = synthetic_dir();
        let cwd = open_registered_root(&fs::canonicalize(&path).unwrap()).unwrap();
        let size = Size::new(80, 10, 8, 19);
        let shared = Shared::new(
            size,
            TerminalPalette::from_rgb(0xffffff, 0, 0x2a4371, 0xffffff),
            || {},
        );
        let (_wake, reader) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut command = Command::new("/bin/sh");
        command.env_clear().env("PATH","/usr/bin:/bin").env("HOME",&path).args(["-c","test -t 0 && test -t 1 || exit 4; test \"$(pwd)\" = \"$HOME\" || exit 5; test \"$(stty size)\" = '10 80' || exit 6; i=0; while [ $i -lt 1600 ]; do printf '%064d\\n' $i; i=$((i+1)); done; printf 'FINAL_TAIL_987\\n'"]);
        assert_eq!(
            run_command(
                &shared,
                reader,
                command,
                cwd,
                path.clone(),
                false,
                spawn_pty
            )
            .unwrap(),
            Some(0)
        );
        let term = shared.term.lock().unwrap();
        let frame = screen::snapshot(&term, &shared.mail.palette);
        let text: String = frame.cells.iter().map(|c| c.character).collect();
        assert!(text.contains("FINAL_TAIL_987"), "final tail missing");
        assert!(term.grid().history_size() <= HISTORY);
        drop(term);
        fs::remove_dir(path).unwrap();
    }
    #[test]
    fn server_stop_waits_for_child_after_pseudoterminal_eof() {
        let path = synthetic_dir();
        let cwd = open_registered_root(&fs::canonicalize(&path).unwrap()).unwrap();
        let shared = Shared::new(
            Size::default(),
            TerminalPalette::from_rgb(0xffffff, 0, 0x2a4371, 0xffffff),
            || {},
        );
        let (wake, reader) = UnixStream::pair().unwrap();
        wake.set_nonblocking(true).unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut command = Command::new("/bin/sh");
        command.env_clear().env("PATH", "/usr/bin:/bin").args([
            "-c",
            "trap 'exec </dev/null >/dev/null 2>&1; sleep 0.75; echo saved > shutdown; exit 0' TERM; \
             echo ready > startup; while IFS= read -r line; do printf %s \"$line\" > console_input; done",
        ]);
        let worker_shared = shared.clone();
        let worker_path = path.clone();
        let worker = std::thread::spawn(move || {
            let code = run_command(
                &worker_shared,
                reader,
                command,
                cwd,
                worker_path,
                true,
                spawn_pty,
            )
            .unwrap();
            worker_shared.mail.status(Status::Exited(code));
        });
        let mut session = Session {
            shared,
            signal: Some(wake),
            worker: Some(worker),
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while !path.join("startup").is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(path.join("startup").is_file());
        assert!(session.input(Input::Bytes(b"unfinished".to_vec())));
        let echo_deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let frame = session.screen(true);
            if frame.is_some_and(|frame| {
                frame
                    .cells
                    .iter()
                    .map(|cell| cell.character)
                    .collect::<String>()
                    .contains("unfinished")
            }) {
                break;
            }
            assert!(
                Instant::now() < echo_deadline,
                "PTY never echoed unfinished input"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.terminate());
        assert!(!session.terminate());
        let deadline = Instant::now() + Duration::from_secs(4);
        while !session.worker_done() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            session.worker_done(),
            "worker did not reap the server child"
        );
        assert!(session.finished());
        assert_eq!(session.status(), Status::Exited(Some(0)));
        assert_eq!(
            fs::read_to_string(path.join("shutdown")).unwrap(),
            "saved\n"
        );
        assert!(
            !path.join("console_input").exists(),
            "Stop must not submit console text"
        );
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn osc_guard_counts_split_sequences_and_refuses_large_payload() {
        let mut g = OscGuard::default();
        g.check(b"\x1b").unwrap();
        g.check(b"]8;;").unwrap();
        assert_eq!(g.check(&vec![b'a'; OSC_LIMIT]), Err(Failure::OutputLimit));
        let mut g = OscGuard::default();
        g.check(b"\x1b\x00").unwrap();
        g.check(b"]8;;").unwrap();
        assert_eq!(g.check(&vec![b'a'; OSC_LIMIT]), Err(Failure::OutputLimit));
        let mut g = OscGuard::default();
        g.check(b"\x1b]0;test\x07hello\x1b]0;again\x1b\\").unwrap();
        assert!(g.osc.is_none());
    }
}
