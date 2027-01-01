//! Один процесс на активного провайдера; в простое каналы спят.

use std::{
    io,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use msstudio_extensions::language::{
    API_VERSION, InstalledPlugin, InstalledProfile, MAX_RESPONSE_BYTES, Operation, Output, Request,
    Response, Snapshot, read_frame,
};
#[cfg(test)]
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::{fs::File, io::Read};

use super::Provider;
use crate::workspace::{PreviewText, SyntaxAnalysis};

pub(crate) struct Input {
    pub(crate) snapshot: Snapshot,
    pub(crate) preview: PreviewText,
    pub(crate) workspace: Option<super::WorkspaceContext>,
    pub(crate) workspace_pending: bool,
    pub(crate) operation: Operation,
    pub(crate) artifacts: Option<Arc<crate::domain::projects::BuildArtifacts>>,
}

pub(crate) enum Report {
    Analysis(PreviewText),
    Completion(Option<msstudio_extensions::language::Completion>),
    Unavailable,
}

#[cfg(test)]
const MAX_EXECUTABLE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CALL_TIME: Duration = Duration::from_secs(3);
const CANCEL_GRANULARITY: Duration = Duration::from_millis(25);

pub(crate) struct Runtime {
    sender: SyncSender<Job>,
    cancel: Arc<AtomicBool>,
    // Drop не ждёт дочерний процесс на UI-потоке. После закрытия sender
    // supervisor завершается и собирает процесс и оба stdio-потока.
}

pub(crate) struct Call {
    result: Receiver<io::Result<Report>>,
    cancel: Arc<AtomicBool>,
}

struct Job {
    input: Input,
    reply: mpsc::Sender<io::Result<Report>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    cancel: Arc<AtomicBool>,
}

impl Runtime {
    pub(crate) fn start(provider: &'static Provider) -> io::Result<Self> {
        let (sender, inbox) = mpsc::sync_channel::<Job>(2);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        thread::Builder::new()
            .name("msstudio-language-provider".into())
            .spawn(move || {
                let mut sessions = ProfileSessions::default();
                while let Ok(job) = inbox.recv() {
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    if job.cancel.load(Ordering::Acquire) {
                        continue;
                    }
                    let result = execute(&mut sessions, provider, job.input, &cancelled);
                    let stopped = result.is_err();
                    if job.reply.send(result).is_ok() {
                        (job.wake)();
                    }
                    if stopped {
                        // Закрываем сессию на первом отказе. Самостоятельно
                        // перезапускать упавший бинарник нельзя.
                        break;
                    }
                }
            })?;
        Ok(Self { sender, cancel })
    }

    pub(crate) fn submit(
        &self,
        input: Input,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Call> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (reply, result) = mpsc::channel();
        self.sender
            .try_send(Job {
                input,
                reply,
                wake,
                cancel: cancel.clone(),
            })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                mpsc::TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe,
            })?;
        Ok(Call { result, cancel })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Call {
    pub(crate) fn take(&self) -> Option<io::Result<Report>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn execute(
    sessions: &mut ProfileSessions,
    provider: &'static Provider,
    input: Input,
    stopping: &AtomicBool,
) -> io::Result<Report> {
    use crate::domain::provider::{Analysis, DiagnosticKind};
    let Input {
        snapshot,
        mut preview,
        workspace,
        workspace_pending,
        operation,
        artifacts,
    } = input;
    if preview.text.len() > msstudio_extensions::language::MAX_DOCUMENT_BYTES {
        sessions.current = None;
        return Ok(match operation {
            Operation::Analyze => {
                let analysis = Analysis::unavailable(DiagnosticKind::ResourceLimit);
                preview.set_syntax_analysis(SyntaxAnalysis::Provider(provider.name(), analysis));
                Report::Analysis(preview)
            }
            _ => Report::Unavailable,
        });
    }
    let request = Request {
        api_version: API_VERSION,
        snapshot,
        source: preview.text.to_string(),
        profile: artifacts
            .as_deref()
            .and_then(|artifacts| provider.plugin_profile(artifacts)),
        operation,
    };
    request.validate().map_err(io::Error::other)?;
    let result = sessions
        .get(request.profile.as_ref(), || Session::spawn(provider))?
        .call(request, stopping)?;
    Ok(match result.output {
        Output::Analysis(mut data) => {
            let projection = workspace
                .as_ref()
                .and_then(|context| context.analyze(&preview, &mut data));
            if projection.is_none() && workspace_pending {
                // Локальные диагностики обновляются независимо от готовности
                // индекса. Временная окраска неизменённых функций и счётчики
                // остаются визуальными; старые цели в IPC не передаются.
                preview.defer_language_workspace();
                super::workspace::retain_pending_function_colors(&preview, &mut data);
            } else {
                preview.clear_pending_language_usages();
            }
            let analysis = Analysis::from_response(&preview.text, data);
            preview.set_syntax_analysis(SyntaxAnalysis::Provider(provider.name(), analysis));
            if let Some((links, usages)) = projection {
                preview.set_language_navigation(links, usages);
            }
            Report::Analysis(preview)
        }
        Output::WorkspaceCompletion(data) => Report::Completion(match workspace {
            Some(context) => context.complete(data),
            None => data.completion,
        }),
        Output::Symbols(_) => return Err(io::ErrorKind::InvalidData.into()),
        Output::Completion(data) => Report::Completion(data),
        Output::Unavailable => Report::Unavailable,
    })
}

#[derive(Default)]
struct ProfileSessions {
    current: Option<ProfileSession>,
}

struct ProfileSession {
    profile: Option<InstalledProfile>,
    session: Session,
}

impl ProfileSessions {
    fn get(
        &mut self,
        profile: Option<&InstalledProfile>,
        spawn: impl FnOnce() -> io::Result<Session>,
    ) -> io::Result<&mut Session> {
        if self
            .current
            .as_ref()
            .is_none_or(|current| !same_profile(current.profile.as_ref(), profile))
        {
            // Реальный переход на другой каталог завершает старый процесс.
            // Это освобождает его страницы аллокатора независимо от
            // платформы и не затрагивает последовательный ввод в одном файле.
            self.current = None;
            self.current = Some(ProfileSession {
                profile: profile.map(copy_profile),
                session: spawn()?,
            });
        }
        self.current
            .as_mut()
            .map(|current| &mut current.session)
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }
}

fn same_plugin(a: &InstalledPlugin, b: &InstalledPlugin) -> bool {
    a.name == b.name && a.version == b.version
}

fn same_profile(a: Option<&InstalledProfile>, b: Option<&InstalledProfile>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            same_plugin(&a.primary, &b.primary)
                && a.addons.len() == b.addons.len()
                && a.addons
                    .iter()
                    .zip(&b.addons)
                    .all(|(a, b)| same_plugin(a, b))
        }
        _ => false,
    }
}

fn copy_profile(profile: &InstalledProfile) -> InstalledProfile {
    let identity = |item: &InstalledPlugin| InstalledPlugin {
        name: item.name.clone(),
        version: item.version.clone(),
    };
    InstalledProfile {
        primary: identity(&profile.primary),
        addons: profile.addons.iter().map(identity).collect(),
        complete: profile.complete,
    }
}

/// Синхронный клиент только для фонового индексатора. Повторно использует
/// уже проверенный транспорт; попадание в дисковый кэш не запускает процесс.
pub(crate) struct IndexSession {
    provider: &'static Provider,
    profile: Option<InstalledProfile>,
    session: Option<Session>,
    serial: u64,
    failed: bool,
}

impl IndexSession {
    pub(crate) fn new(provider: &'static Provider, profile: Option<InstalledProfile>) -> Self {
        Self {
            provider,
            profile,
            session: None,
            serial: 0,
            failed: false,
        }
    }

    pub(crate) fn index(
        &mut self,
        source: &str,
        stop: &AtomicBool,
    ) -> io::Result<msstudio_extensions::language::DocumentSymbols> {
        if stop.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.failed || !self.provider.supports_workspace() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        if source.len() > msstudio_extensions::language::MAX_DOCUMENT_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        let result = (|| {
            if self.session.is_none() {
                self.session = Some(Session::spawn(self.provider)?);
            }
            let request = Request {
                api_version: API_VERSION,
                snapshot: Snapshot {
                    request: self.serial,
                    document: self.serial,
                    context: 0,
                },
                source: source.to_owned(),
                profile: self.profile.as_ref().map(copy_profile),
                operation: Operation::IndexDocument,
            };
            let output = self
                .session
                .as_ref()
                .ok_or(io::ErrorKind::BrokenPipe)?
                .call(request, stop)?
                .output;
            match output {
                Output::Symbols(symbols) => Ok(symbols),
                _ => Err(io::ErrorKind::InvalidData.into()),
            }
        })();
        if result.is_err() {
            self.failed = true;
            self.session = None;
        }
        result
    }
}

struct Session {
    child: Child,
    input: Option<SyncSender<Arc<Request>>>,
    output: Option<Receiver<io::Result<Vec<u8>>>>,
    workers: Vec<JoinHandle<()>>,
}

impl Session {
    fn spawn(provider: &Provider) -> io::Result<Self> {
        let path = verified_executable(provider)?;
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut command = Command::new(&path);
        command
            .current_dir(parent)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Self::from_child(command.spawn()?)
    }

    fn from_child(child: Child) -> io::Result<Self> {
        let mut session = Self {
            child,
            input: None,
            output: None,
            workers: Vec::new(),
        };
        let mut stdin = session
            .child
            .stdin
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        let mut stdout = session
            .child
            .stdout
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        let (send, input) = mpsc::sync_channel::<Arc<Request>>(1);
        let (output, receive) = mpsc::sync_channel(1);
        let reader = thread::Builder::new()
            .name("msstudio-language-stdout".into())
            .spawn(move || {
                loop {
                    let bytes = match read_frame(&mut stdout, MAX_RESPONSE_BYTES) {
                        Ok(Some(bytes)) => Ok(bytes),
                        Ok(None) => break,
                        Err(error) => {
                            let _ = output.send(Err(error));
                            break;
                        }
                    };
                    if output.send(bytes).is_err() {
                        break;
                    }
                }
            })?;
        session.workers.push(reader);
        let writer = thread::Builder::new()
            .name("msstudio-language-stdin".into())
            .spawn(move || {
                while let Ok(request) = input.recv() {
                    if request.write_frame(&mut stdin).is_err() {
                        break;
                    }
                }
            })?;
        session.workers.push(writer);
        session.input = Some(send);
        session.output = Some(receive);
        Ok(session)
    }

    fn call(&self, request: Request, stopping: &AtomicBool) -> io::Result<Response> {
        let request = Arc::new(request);
        let input = self.input.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        let output = self.output.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        input
            .try_send(request.clone())
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        let deadline = Instant::now() + MAX_CALL_TIME;
        loop {
            if stopping.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            // При отмене отдельной ревизии дочитываем её конечный кадр:
            // следующая версия не требует стартовать процесс заново.
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match output.recv_timeout(wait.min(CANCEL_GRANULARITY)) {
                Ok(bytes) => {
                    return Response::decode(&bytes?, &request).map_err(io::Error::other);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.input = None;
        self.output = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn verified_executable(provider: &Provider) -> io::Result<std::path::PathBuf> {
    if let Some(installed) = provider.installed_package() {
        installed.verify_for_launch().map_err(io::Error::other)?;
        return Ok(provider.executable.clone());
    }
    // Синтетические провайдеры существуют только в тестах транспорта.
    #[cfg(not(test))]
    return Err(io::ErrorKind::PermissionDenied.into());
    #[cfg(test)]
    verify_synthetic(provider)
}

#[cfg(test)]
fn verify_synthetic(provider: &Provider) -> io::Result<std::path::PathBuf> {
    let path = &provider.executable;
    // Каталог поставки — часть доверенной локальной установки IDE.
    // Ссылки, проекты и PATH не являются путями установки.
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if !parent.symlink_metadata()?.is_dir() || !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let len = file.metadata()?.len();
    if len == 0 || len > MAX_EXECUTABLE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut digest = Sha256::new();
    let mut source = file.take(MAX_EXECUTABLE_BYTES + 1);
    let mut buffer = [0; 16 * 1024];
    let mut count = 0u64;
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        count += read as u64;
        digest.update(&buffer[..read]);
    }
    let bytes = digest.finalize();
    let decode = |digit: u8| -> u8 {
        if digit <= b'9' {
            digit - b'0'
        } else {
            digit - b'a' + 10
        }
    };
    let expected = provider
        .descriptor
        .sha256
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| (decode(pair[0]) << 4) | decode(pair[1]));
    if count != len || !bytes.iter().copied().eq(expected) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path.clone())
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::SystemTime};

    use msstudio_extensions::language::ProviderDescriptor;

    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn create() -> Self {
            let time = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("msstudio-provider-{}-{time}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn checks_trusted_binary_contents_before_starting_any_process() {
        let area = Fixture::create();
        let executable = area.0.join("program");
        // Известный SHA-256 строки abc; содержимое вообще не исполняется.
        let descriptor = ProviderDescriptor {
            workspace_symbols: false,
            id: "synthetic".into(),
            name: "Synthetic".into(),
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            artifact_owner: None,
            extensions: vec!["synthetic".into()],
            exclusions: vec![],
        };
        let provider = Provider {
            descriptor,
            executable: executable.clone(),
            active: true,
            installed: None,
        };
        fs::write(&executable, b"abc").unwrap();
        assert_eq!(verified_executable(&provider).unwrap(), executable);
        fs::write(&executable, b"abd").unwrap();
        assert_eq!(
            verified_executable(&provider).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        #[cfg(unix)]
        {
            fs::remove_file(&executable).unwrap();
            let linked = area.0.join("known");
            fs::write(&linked, b"abc").unwrap();
            std::os::unix::fs::symlink(linked, &executable).unwrap();
            assert_eq!(
                verified_executable(&provider).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn same_trusted_bridge_runs_an_unrelated_synthetic_language() {
        let area = Fixture::create();
        let executable = area.0.join("fixture-language");
        let code = area.0.join("fixture.rs");
        // Независимый синтетический провайдер не использует анализатор,
        // пакет и идентификатор Skript. Нужен только транспорт редактора.
        fs::write(&code, r##"
use std::io::{self, Read, Write};
fn main() -> io::Result<()> {
    let (mut stdin, mut stdout) = (io::stdin().lock(), io::stdout().lock());
    while let Ok(()) = read(&mut stdin, &mut stdout) {}
    Ok(())
}
fn read(stdin: &mut impl Read, stdout: &mut impl Write) -> io::Result<()> {
    let mut length = [0; 4];
    stdin.read_exact(&mut length)?;
    let mut body = vec![0; u32::from_le_bytes(length) as usize];
    stdin.read_exact(&mut body)?;
    let body = String::from_utf8(body).unwrap();
    let snapshot = body.split("\"snapshot\":").nth(1).unwrap().split_inclusive('}').next().unwrap();
    let value = if body.contains("\"kind\":\"analyze\"") {
        r#"{"kind":"analysis","value":{"coverage":"complete","highlights":[{"range":{"start":0,"end":3},"role":"keyword"}],"diagnostics":[],"folds":[],"hovers":[]}}"#
    } else {
        r#"{"kind":"completion","value":{"range":{"start":0,"end":3},"prefix":"sum","candidates":[{"label":"summation","insert":"summation","detail":"synthetic"}]}}"#
    };
    let reply = format!(r#"{{"api_version":1,"snapshot":{snapshot},"output":{value}}}"#);
    stdout.write_all(&(reply.len() as u32).to_le_bytes())?;
    stdout.write_all(reply.as_bytes())?;
    stdout.flush()
}
"##).unwrap();
        let compile = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--edition=2024", "-C", "strip=symbols", "-o"])
            .arg(&executable)
            .arg(&code)
            .status()
            .unwrap();
        assert!(compile.success());
        let hash: String = Sha256::digest(fs::read(&executable).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let provider = Provider {
            descriptor: ProviderDescriptor {
                workspace_symbols: false,
                id: "synthetic".into(),
                name: "Synthetic".into(),
                sha256: hash,
                artifact_owner: None,
                extensions: vec!["synthetic".into()],
                exclusions: vec![],
            },
            executable,
            active: true,
            installed: None,
        };
        let session = Session::spawn(&provider).unwrap();
        let cancel = AtomicBool::new(false);
        let source = |serial, operation| Request {
            api_version: API_VERSION,
            snapshot: Snapshot {
                request: serial,
                document: 1,
                context: 0,
            },
            source: "sum".into(),
            profile: None,
            operation,
        };
        let analyzed = session
            .call(source(1, Operation::Analyze), &cancel)
            .unwrap();
        assert!(matches!(analyzed.output, Output::Analysis(a) if a.highlights.len() == 1));
        let completed = session
            .call(source(2, Operation::Complete { caret: 3 }), &cancel)
            .unwrap();
        assert!(
            matches!(completed.output, Output::Completion(Some(c)) if c.candidates[0].insert == "summation")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_different_effective_profile_reaps_the_old_process() {
        let spawn = || {
            let child = Command::new("/usr/bin/sleep")
                .arg("30")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            Session::from_child(child)
        };
        let profile = |version: &str, complete| InstalledProfile {
            primary: InstalledPlugin {
                name: "Synthetic".into(),
                version: version.into(),
            },
            addons: Vec::new(),
            complete,
        };
        let mut sessions = ProfileSessions::default();
        let initial = sessions
            .get(Some(&profile("1.0", false)), spawn)
            .unwrap()
            .child
            .id();
        let same = sessions
            .get(Some(&profile("1.0", true)), || {
                panic!("процесс нужен тот же")
            })
            .unwrap()
            .child
            .id();
        assert_eq!(initial, same);
        let changed = sessions
            .get(Some(&profile("2.0", true)), spawn)
            .unwrap()
            .child
            .id();
        assert_ne!(initial, changed);
        assert!(!PathBuf::from(format!("/proc/{initial}")).exists());
        drop(sessions);
        assert!(!PathBuf::from(format!("/proc/{changed}")).exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sleeping_child_cannot_outlive_failed_session() {
        // Процесс не читает stdin и гарантированно не отвечает по протоколу.
        // Здесь проверяется настоящий тайм-аут, а не случайная задержка.
        let child = Command::new("/usr/bin/sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let session = Session::from_child(child).unwrap();
        let request = Request {
            api_version: API_VERSION,
            snapshot: Snapshot {
                request: 1,
                document: 1,
                context: 0,
            },
            source: String::new(),
            profile: None,
            operation: Operation::Analyze,
        };
        assert_eq!(
            session
                .call(request, &AtomicBool::new(false))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        drop(session);
        assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    }
}
