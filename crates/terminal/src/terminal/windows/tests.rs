use super::*;
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

struct Area(PathBuf);
impl Area {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = env::temp_dir().join(format!(
                "msstudio-conpty-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(fs::canonicalize(path).unwrap()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("synthetic directory: {error}"),
            }
        }
    }
}
impl Drop for Area {
    fn drop(&mut self) {
        // Tests create this unique directory and own all its files.
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn palette() -> TerminalPalette {
    TerminalPalette::from_rgb(0xffffff, 0, 0x2a4371, 0xffffff)
}
fn cmd() -> PathBuf {
    let root = PathBuf::from(env::var_os("SystemRoot").unwrap());
    fs::canonicalize(root.join(r"System32\cmd.exe")).unwrap()
}
fn start_process(executable: &Path, args: &[&str], path: &Path, server: bool) -> Session {
    let shared = Shared::new(Size::new(80, 10, 8, 19), palette(), || {});
    let signal = Arc::new(Signal::new().unwrap());
    let worker_signal = signal.clone();
    let worker_shared = shared.clone();
    let executable = executable.to_owned();
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let path = Arc::new(path.to_owned());
    let worker = std::thread::spawn(move || {
        let status = match run_command(
            worker_shared.clone(),
            worker_signal,
            "fixture".into(),
            path.clone(),
            server.then_some(ServerCoreKind::Vanilla),
            |console| {
                console
                    .spawn(&executable, &args, &path)
                    .map_err(|_| Failure::Pty)
            },
        ) {
            Ok(code) => Status::Exited(code),
            Err(fail) => Status::Failed(fail),
        };
        worker_shared.mail.status(status);
    });
    Session {
        shared,
        signal: Some(signal),
        worker: Some(worker),
    }
}
fn screen_text(session: &Session) -> String {
    session
        .screen(true)
        .map(|s| s.cells.iter().map(|c| c.character).collect())
        .unwrap_or_default()
}
fn wait_for_text(session: &Session, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if screen_text(session).contains(text) {
            return;
        }
        assert!(
            Instant::now() < deadline && session.status().live(),
            "missing {text}: {:?}; {}",
            session.status(),
            screen_text(session)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn finish(session: &mut Session) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !session.finished() {
        assert!(
            Instant::now() < deadline,
            "worker must finish and reap: {:?}",
            session.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn real_conpty_reports_exit_code_and_tail() {
    let area = Area::new();
    let mut session = start_process(
        &cmd(),
        &["/d", "/q", "/c", "echo FINAL_TAIL_987 & exit /b 37"],
        &area.0,
        false,
    );
    finish(&mut session);
    assert_eq!(session.status(), Status::Exited(Some(37)));
    assert!(screen_text(&session).contains("FINAL_TAIL_987"));
}

#[test]
fn real_conpty_accepts_input_and_resize_without_polling_idle() {
    let area = Area::new();
    let mut session = start_process(
        &cmd(),
        &["/d", "/q", "/k", "echo READY_123"],
        &area.0,
        false,
    );
    wait_for_text(&session, "READY_123");
    session.resize(Size::new(100, 16, 8, 19));
    let deadline = Instant::now() + Duration::from_secs(3);
    while session.shared.mail.queue.lock().unwrap().size != Size::new(100, 16, 8, 19) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.input(Input::Bytes(b"set /p X=INPUT_REQUEST:\r".to_vec())));
    wait_for_text(&session, "INPUT_REQUEST:");
    assert!(session.input(Input::Bytes(b"VALUE987\recho RESULT_%X%\r".to_vec())));
    wait_for_text(&session, "RESULT_VALUE987");
    assert!(session.input(Input::Bytes(b"exit /b 23\r".to_vec())));
    finish(&mut session);
    assert_eq!(session.status(), Status::Exited(Some(23)));
}

#[test]
fn registered_shell_starts_in_pinned_directory() {
    let area = Area::new();
    let cwd = area.0.join("shell fixture");
    fs::create_dir(&cwd).unwrap();
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let project = repo.create("Fixture shell").unwrap();
    let project = repo.add_root(&project.id(), "Fixture", &cwd).unwrap();
    let mut session = Session::start(
        Program::Shell(Directory::Assembly {
            project: project.id(),
            binding: project.roots()[0].binding(),
        }),
        Ok(repo),
        Size::default(),
        palette(),
        || {},
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    while !session.status().accepts_input() {
        assert!(
            Instant::now() < deadline && session.status().live(),
            "shell: {:?}",
            session.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.input(Input::Bytes(
        b"echo LOCAL_FIXTURE > cwd-proof.txt\r".to_vec()
    )));
    wait_for_text(&session, "LOCAL_FIXTURE");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cwd.join("cwd-proof.txt").is_file() {
        assert!(
            Instant::now() < deadline,
            "shell did not use registered cwd"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // The pinned path is passed in conventional DOS form for interactive
    // shells; their prompt/children must not expose the verbatim prefix.
    assert!(session.input(Input::Bytes(b"cmd /d /c cd > cwd-path.txt\r".to_vec())));
    let deadline = Instant::now() + Duration::from_secs(5);
    let shown = loop {
        if let Ok(bytes) = fs::read(cwd.join("cwd-path.txt"))
            && !bytes.is_empty()
        {
            break bytes;
        }
        assert!(Instant::now() < deadline, "shell did not print cwd");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(!shown.starts_with(b"\\\\?\\"));
    assert!(session.input(Input::Bytes(b"exit\r".to_vec())));
    finish(&mut session);
    assert!(matches!(session.status(), Status::Exited(Some(_))));
}

// This test uses an ordinary synthetic JVM process with a shutdown hook, not a
// Minecraft server, world or downloaded dependency. It is an opt-in test for
// a machine which already has JDK on PATH (javac + java).
#[test]
#[ignore = "requires a local JDK on PATH; synthetic JVM only"]
fn real_server_session_delivers_interrupt_and_waits_for_shutdown_hook() {
    synthetic_jvm_shutdown(false);
}

#[test]
#[ignore = "requires a local JDK on PATH; synthetic JVM only"]
fn second_stop_reaps_hung_synthetic_jvm_on_windows() {
    synthetic_jvm_shutdown(true);
}

fn synthetic_jvm_shutdown(hung: bool) {
    use crate::projects::{CoreEvidence, ServerCore, ServerCoreKind};
    use std::{io::Write, os::windows::process::CommandExt, process::Command};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    use zip::{ZipWriter, write::SimpleFileOptions};
    let area = Area::new();
    let server = area.0.join("synthetic server");
    fs::create_dir(&server).unwrap();
    if hung {
        fs::write(server.join("hang.flag"), b"hung").unwrap();
    }
    let java = env::split_paths(&env::var_os("PATH").unwrap())
        .filter(|p| p.is_absolute())
        .find_map(|p| {
            fs::canonicalize(p.join("java.exe"))
                .ok()
                .filter(|j| j.with_file_name("javac.exe").is_file())
        })
        .expect("installed JDK");
    let source = area.0.join("Main.java");
    fs::write(
        &source,
        r#"package io.papermc.paperclip;
import java.nio.file.*;
public class Main {
 public static void main(String[] args) throws Exception {
  Runtime.getRuntime().addShutdownHook(new Thread(() -> {
   try {
    if (Files.exists(Path.of("hang.flag"))) {
     System.out.println("SYNTHETIC_JVM_STUCK");
     Thread.sleep(60000);
    } else { Thread.sleep(350); Files.writeString(Path.of("shutdown.txt"), "saved"); }
   }
   catch (Exception e) { throw new RuntimeException(e); }
  }));
  System.out.println("SYNTHETIC_JVM_READY");
  Thread.sleep(60000);
 }
}"#,
    )
    .unwrap();
    let output = Command::new(java.with_file_name("javac.exe"))
        .arg("-d")
        .arg(&area.0)
        .arg(&source)
        .current_dir(&area.0)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "javac fixture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let jar_path = server.join("test fixture.jar");
    let mut jar = ZipWriter::new(File::create(&jar_path).unwrap());
    jar.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())
        .unwrap();
    jar.write_all(b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n")
        .unwrap();
    jar.start_file(
        "io/papermc/paperclip/Main.class",
        SimpleFileOptions::default(),
    )
    .unwrap();
    jar.write_all(&fs::read(area.0.join("io/papermc/paperclip/Main.class")).unwrap())
        .unwrap();
    drop(jar.finish().unwrap());
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let project = repo.create("Fixture").unwrap();
    let project = repo.add_root(&project.id(), "Fixture", &server).unwrap();
    let binding = project.roots()[0].binding();
    let core = ServerCore {
        kind: ServerCoreKind::Paperclip,
        evidence: CoreEvidence::Launcher,
        jar: "test fixture.jar".into(),
        minecraft_version: None,
        implementation_version: None,
        build_number: None,
        git_commit: None,
        protocol_version: None,
        minecraft_java_version: None,
    };
    let mut settings = crate::projects::ServerRunSettings::legacy();
    settings.java = crate::projects::JavaRuntime::Local(java);
    repo.save_run_settings(project.id(), &binding, None, settings.clone())
        .unwrap();
    let target = ServerLaunch::new(
        project.id(),
        binding,
        &core,
        "Fixture".into(),
        Some(settings),
    )
    .unwrap();
    let mut session = Session::start(
        Program::Server(target),
        Ok(repo),
        Size::default(),
        palette(),
        || {},
    );
    wait_for_text(&session, "SYNTHETIC_JVM_READY");
    assert!(!session.force_stop());
    assert!(session.terminate());
    assert!(!session.terminate());
    assert!(matches!(session.status(), Status::Stopping));
    if hung {
        wait_for_text(&session, "SYNTHETIC_JVM_STUCK");
        assert_eq!(session.status(), Status::Stopping);
        assert!(!session.worker_done());
        assert!(session.force_stop());
        assert!(!session.force_stop());
        finish(&mut session);
        assert!(session.worker_joined());
        assert!(matches!(session.status(), Status::Exited(_)));
        assert!(screen_text(&session).contains("SYNTHETIC_JVM_STUCK"));
        assert!(!session.force_stop());
        assert!(!server.join("shutdown.txt").exists());
        return;
    }
    finish(&mut session);
    assert!(matches!(session.status(), Status::Exited(Some(_))));
    assert_eq!(
        fs::read_to_string(server.join("shutdown.txt")).unwrap(),
        "saved"
    );
}
