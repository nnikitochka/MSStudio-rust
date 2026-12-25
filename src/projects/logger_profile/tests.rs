use std::{fs, io::Write, path::Path, sync::atomic::AtomicBool};

use sha2::{Digest, Sha256};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::projects::tests::TestArea;

const PAPER_XML: &str = r#"
<Configuration>
  <Appenders>
    <Queue name="GUI"><PatternLayout pattern="%highlightGUIError{%p %msg}"/></Queue>
    <TerminalConsole name="TTY">
      <PatternLayout>
        <LoggerNamePatternSelector defaultPattern="%highlightError{[%d{HH:mm:ss} %level]: [%logger] %msg%n%xEx{full}}">
          <PatternMatch key="Minecraft" pattern="%highlightError{[%d{HH:mm:ss} %level]: %msg%n%xEx{full}}"/>
        </LoggerNamePatternSelector>
      </PatternLayout>
    </TerminalConsole>
    <RollingRandomAccessFile name="File" fileName="logs/latest.log">
      <PatternLayout pattern="[%d{HH:mm:ss}] [%t/%level]: %stripAnsi{%msg}%n"/>
    </RollingRandomAccessFile>
    <Async name="Async"><AppenderRef ref="File"/><AppenderRef ref="TTY"/><AppenderRef ref="GUI"/></Async>
  </Appenders>
  <Loggers><Root level="info"><AppenderRef ref="Async"/></Root></Loggers>
</Configuration>
"#;

fn xml_console(pattern: &str) -> String {
    format!(
        r#"<Configuration><Appenders>
<Console name="CONSOLE"><PatternLayout pattern="{pattern}"/></Console>
</Appenders><Loggers><Root level="info"><AppenderRef ref="CONSOLE"/></Root></Loggers></Configuration>"#
    )
}

fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn direct(path: &Path, config_name: &str, config: &[u8]) {
    write_jar(
        path,
        &[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\nMain-Class: org.bukkit.craftbukkit.Main\nImplementation-Version: git-Spigot-test\n\n"),
            ("org/bukkit/craftbukkit/Main.class", b"test marker"),
            (config_name, config),
        ],
    );
}

fn fixture(area: &TestArea) -> (ProjectRepository, LogScope, std::path::PathBuf) {
    let repository = area.repo();
    let root = area.dir("server");
    let project = repository.create("Logger profile").unwrap();
    let project = repository.add_root(&project.id(), "build", &root).unwrap();
    (
        repository,
        LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        },
        root,
    )
}

#[test]
fn log4j_literal_palette_and_range_targets() {
    let xml = xml_console(
        "%d{HH:mm:ss} [%t] %highlight{%-5level}{WARN=underline #aa4499 bg_bright_blue, ERROR=bold red, INFO=normal}: %msg%n",
    );
    let palette = config::log4j_xml(&xml).unwrap();
    assert_eq!(palette.source, LoggerProfileSource::Log4j2);
    assert_eq!(palette.target, SeverityTarget::Level);
    assert_eq!(
        palette.styles[Severity::Warn as usize],
        Some(SeverityStyle {
            foreground: Some(LoggerColor::Rgb([0xaa, 0x44, 0x99])),
            background: Some(LoggerColor::Ansi(12)),
            underline: true,
            ..SeverityStyle::default()
        })
    );
    assert_eq!(palette.styles[Severity::Info as usize], None);
    assert_eq!(
        palette.styles[Severity::Trace as usize],
        Some(SeverityStyle::ansi(0, false))
    );
    let profile = LoggerProfile {
        palette,
        evidence: None,
    };
    let text = concat!(
        "[21:02:03] [сервер/WARN]: § Пример INFO\r\n",
        "не заголовок WARN в сообщении\n",
        "21:02:03.123 [main] ERROR com.example.Server - текст\n",
        "[21:02:03 INFO]: без свойства\n",
        "fake [21:02:03 ERROR]: not a header\n",
    );
    let hits = profile
        .paint_ranges(text)
        .map(|(range, _)| &text[range])
        .collect::<Vec<_>>();
    assert_eq!(hits, ["WARN", "ERROR"]);
    let xml = xml_console("[%d{HH:mm:ss} %p]: %style{%msg}{bright_magenta}%n");
    let palette = config::log4j_xml(&xml).unwrap();
    assert_eq!(palette.target, SeverityTarget::Message);
    let profile = LoggerProfile {
        palette,
        evidence: None,
    };
    let line = "[21:02:03 INFO]:  Message with WARN";
    let (range, style) = profile.paint_ranges(line).next().unwrap();
    assert_eq!(&line[range], "Message with WARN");
    assert_eq!(style, SeverityStyle::ansi(13, false));
}

#[test]
fn terminal_profile_reads_only_connected_console_and_rejects_conflict() {
    let palette = config::log4j_xml(PAPER_XML).unwrap();
    assert_eq!(palette.source, LoggerProfileSource::TerminalConsoleAppender);
    assert_eq!(palette.target, SeverityTarget::Line);
    assert_eq!(
        palette.styles[Severity::Warn as usize],
        Some(SeverityStyle::ansi(3, true))
    );
    assert_eq!(
        palette.styles[Severity::Fatal as usize],
        Some(SeverityStyle::ansi(1, true))
    );
    assert_eq!(palette.styles[Severity::Info as usize], None);
    let profile = LoggerProfile {
        palette,
        evidence: None,
    };
    let line = "[22:47:01] [Server thread/WARN]: Failed to load world";
    assert_eq!(profile.paint_ranges(line).next().unwrap().0, 0..line.len());
    let different = PAPER_XML.replacen(
        "pattern=\"%highlightError{[%d{HH:mm:ss} %level]: %msg%n%xEx{full}}\"",
        "pattern=\"%highlight{%level}{WARN=red} %msg%n\"",
        1,
    );
    assert!(config::log4j_xml(&different).is_none());
    let disconnected = PAPER_XML.replace("<AppenderRef ref=\"TTY\"/>", "");
    assert!(config::log4j_xml(&disconnected).is_none());
    let custom = PAPER_XML
        .replace("<Queue name=\"GUI\">", "<CustomAppender name=\"GUI\">")
        .replace("</Queue>", "</CustomAppender>");
    assert!(config::log4j_xml(&custom).is_none());
    assert!(config::log4j_xml(&xml_console("%highlightError{%p %msg}")).is_none());
    // Velocity-файл с LoggerNamePatternSelector: формат строки отличается,
    // но terminal-палитра одинакова в двух ветках.
    let velocity = PAPER_XML
        .replace(
            "[%d{HH:mm:ss} %level]: [%logger] %msg%n%xEx{full}",
            "[%d{HH:mm:ss} %level] [%logger]: %msg%n%xEx",
        )
        .replace(
            "[%d{HH:mm:ss} %level]: %msg%n%xEx{full}",
            "[%d{HH:mm:ss} %level]: %msg%n%xEx",
        );
    assert_eq!(config::log4j_xml(&velocity), Some(palette));
    let velocity_line = "[22:47:01] [Netty/WARN] [proxy]: disconnect";
    assert_eq!(
        profile.paint_ranges(velocity_line).next().unwrap().0,
        0..velocity_line.len()
    );
}

#[test]
fn properties_logback_and_jul_have_distinct_palettes() {
    let properties = r#"
appender.out.type=Console
appender.out.name=OUT
appender.out.layout.type=PatternLayout
appender.out.layout.pattern=[%d{HH:mm:ss} %p]: %highlight{%msg}{STYLE=logback}
appender.async.type=Async
appender.async.name=ASYNC
appender.async.appenderRef.out.ref=OUT
rootLogger.appenderRef.async.ref=ASYNC
"#;
    let palette = config::log4j_properties(properties).unwrap();
    assert_eq!(palette.source, LoggerProfileSource::Log4j2);
    assert_eq!(palette.target, SeverityTarget::Message);
    assert_eq!(
        palette.styles[Severity::Warn as usize],
        Some(SeverityStyle::ansi(1, false))
    );

    let logback = r#"
<configuration>
   <appender name="STDOUT" class="ch.qos.logback.core.ConsoleAppender">
     <encoder><pattern>%d{HH:mm:ss.SSS} [%thread] %highlight(%-5level) %logger{36} - %msg%n</pattern></encoder>
   </appender>
   <root level="debug"><appender-ref ref="STDOUT" /></root>
</configuration>
"#;
    let palette = config::logback_xml(logback).unwrap();
    assert_eq!(palette.source, LoggerProfileSource::Logback);
    assert_eq!(palette.target, SeverityTarget::Level);
    assert_eq!(
        palette.styles[Severity::Info as usize],
        Some(SeverityStyle::ansi(4, false))
    );
    assert_eq!(palette.styles[Severity::Debug as usize], None);
    assert!(config::jul_properties(
        "handlers=java.util.logging.ConsoleHandler\n"
    ));
    assert!(!config::jul_properties(
        "handlers=com.example.UnknownFormatter\n"
    ));
    let profile = LoggerProfile {
        palette: Palette::fallback(LoggerProfileSource::JulFallback),
        evidence: None,
    };
    let line = "WARNING: plugin output";
    assert_eq!(profile.paint_ranges(line).next().unwrap().0, 0..7);
    assert!(
        LoggerProfile::fallback()
            .paint_ranges(line)
            .next()
            .is_none()
    );
}

#[test]
fn unresolved_configs_or_non_header_text_remain_ordinary() {
    for pattern in [
        "%highlight{%p %msg}{WARN=${sys:warnStyle}}",
        "%highlight{%p %msg}{disableAnsi=true}",
        "%highlight{%p %msg}{WARN=rainbow}",
        "%highlight{%p %msg}{WARNING=red}",
        "%highlight{%p %msg}{FINE=green}",
        "%highlight{%p %msg}{WARN=RESET red}",
        "%highlight{%p %msg}{WARN=red BG_DEFAULT}",
        "%replace{%msg}{literal}{%highlight{%level}{WARN=red}}",
        "%notEmpty{%highlight{%p %msg}}",
        "'%highlight{%p}{WARN=yellow}'",
        "%highlight{%p %replace{%msg}{x}{y}}",
        "%highlight{%p %level %msg}",
        "%highlight{%p{WARN=custom} %msg}",
        "%%highlight{%p %msg}{WARN=yellow}",
        "%highlight{%p %msg}{STYLE=logback, WARN=yellow}",
        "%highlight{%p %msg",
    ] {
        assert!(
            config::log4j_xml(&xml_console(pattern)).is_none(),
            "{pattern}"
        );
    }
    assert!(config::log4j_xml(r#"<!DOCTYPE cfg [<!ENTITY x SYSTEM "file:///etc/hosts">]><Configuration>&x;</Configuration>"#).is_none());
    assert!(
        config::log4j_xml("<Configuration><include file='other.xml'/></Configuration>").is_none()
    );
    let profile = LoggerProfile::fallback();
    for line in [
        "player said WARN caution here",
        "    at pkg.WARN(Throwable.java:137)",
        "[thread/WARN]: missing outer timestamp",
        "[99:99:99 WARN]: impossible time",
        "[22:21:02] [name/ERRORFUL]: no complete token",
        "WARN: user message, not a JUL profile",
        "é 💥",
    ] {
        assert!(profile.paint_ranges(line).next().is_none(), "{line}");
    }
}

#[test]
fn bound_direct_core_palette_invalidation_and_ambiguity() {
    let area = TestArea::new();
    let (repository, scope, root) = fixture(&area);
    let jar = root.join("server.jar");
    let cancel = AtomicBool::new(false);
    let absent = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(absent.source(), LoggerProfileSource::AppFallback);
    assert_eq!(absent.source_jar(), None);
    assert!(absent.is_current(&scope));
    assert_eq!(
        absent.style(Severity::Trace),
        Some(SeverityStyle::ansi(8, false))
    );
    assert_eq!(
        absent.style(Severity::Debug),
        Some(SeverityStyle::ansi(8, false))
    );
    assert_eq!(absent.style(Severity::Info), None);

    let old_xml = xml_console("%highlight{[%d{HH:mm:ss} %level]: %msg%n}{WARN=magenta}");
    direct(&jar, "log4j2.xml", old_xml.as_bytes());
    assert!(!absent.is_current(&scope));
    let profile = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(profile.source(), LoggerProfileSource::Log4j2);
    assert_eq!(profile.source_jar(), Some(Path::new("server.jar")));
    assert_eq!(
        profile.style(Severity::Warn),
        Some(SeverityStyle::ansi(5, false))
    );
    assert!(profile.is_current(&scope));
    let new_xml = xml_console("%highlight{[%d{HH:mm:ss} %level]: %msg%n}{WARN=blue}");
    direct(&root.join("replacement"), "log4j2.xml", new_xml.as_bytes());
    fs::rename(root.join("replacement"), &jar).unwrap();
    assert!(!profile.is_current(&scope));
    let current = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(
        current.style(Severity::Warn),
        Some(SeverityStyle::ansi(4, false))
    );
    direct(&root.join("second.jar"), "log4j2.xml", old_xml.as_bytes());
    assert!(!current.is_current(&scope));
    let ambiguous = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(ambiguous.source(), LoggerProfileSource::AppFallback);
    assert_eq!(ambiguous.source_jar(), None);
    assert!(ambiguous.is_current(&scope));
    fs::remove_file(root.join("second.jar")).unwrap();
    assert!(!ambiguous.is_current(&scope));
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        LoggerProfile::load(&repository, &scope, &cancel).unwrap_err(),
        LogError::Cancelled
    );
}

#[test]
fn paper_uses_only_digest_verified_local_version_declared_by_launcher() {
    let area = TestArea::new();
    let (repository, scope, root) = fixture(&area);
    let rel = "versions/1.21.11/purpur-1.21.11.jar";
    let version = root.join(rel);
    write_jar(&version, &[("log4j2.xml", PAPER_XML.as_bytes())]);
    let bytes = fs::read(&version).unwrap();
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    let mut hex = String::new();
    for n in digest {
        use std::fmt::Write as _;
        write!(&mut hex, "{n:02x}").unwrap();
    }
    let declared = format!("{hex}\t1.21.11\t1.21.11/purpur-1.21.11.jar\n");
    write_jar(
        &root.join("boot.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Main\n\n",
            ),
            ("io/papermc/paperclip/Main.class", b"test marker"),
            ("META-INF/main-class", b"org.bukkit.craftbukkit.Main"),
            ("META-INF/versions.list", declared.as_bytes()),
        ],
    );
    let cancel = AtomicBool::new(false);
    let profile = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(
        profile.source(),
        LoggerProfileSource::TerminalConsoleAppender
    );
    assert_eq!(profile.source_jar(), Some(Path::new(rel)));
    assert!(profile.is_current(&scope));
    assert_eq!(fs::read(&version).unwrap(), bytes);

    let boot = root.join("boot.jar");
    let original = fs::read(&boot).unwrap();
    write_jar(
        &boot,
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Main\n\n",
            ),
            ("io/papermc/paperclip/Main.class", b"test marker"),
            ("META-INF/main-class", b"org.bukkit.craftbukkit.Main"),
            ("META-INF/versions.list", declared.as_bytes()),
            (
                "log4j2.xml",
                xml_console("%highlight{%p}{WARN=red}").as_bytes(),
            ),
        ],
    );
    assert_eq!(
        LoggerProfile::load(&repository, &scope, &cancel)
            .unwrap()
            .source(),
        LoggerProfileSource::AppFallback
    );
    fs::write(&boot, original).unwrap();
    let profile = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(
        profile.source(),
        LoggerProfileSource::TerminalConsoleAppender
    );

    write_jar(
        &version,
        &[(
            "log4j2.xml",
            xml_console("%highlight{%p}{WARN=blue}").as_bytes(),
        )],
    );
    assert!(!profile.is_current(&scope));
    let mismatched = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(mismatched.source(), LoggerProfileSource::AppFallback);
    assert_eq!(mismatched.source_jar(), None);
    assert!(mismatched.is_current(&scope));
    fs::remove_file(&version).unwrap();
    assert!(!mismatched.is_current(&scope));
    let absent = LoggerProfile::load(&repository, &scope, &cancel).unwrap();
    assert_eq!(absent.source(), LoggerProfileSource::AppFallback);
    assert!(absent.is_current(&scope));
    fs::write(&version, bytes).unwrap();
    assert!(!absent.is_current(&scope));
    assert_eq!(
        LoggerProfile::load(&repository, &scope, &cancel)
            .unwrap()
            .source(),
        LoggerProfileSource::TerminalConsoleAppender
    );
}

#[test]
fn refuses_oversized_logger_configuration_and_unverified_alias() {
    let area = TestArea::new();
    let (repository, scope, root) = fixture(&area);
    let jar = root.join("server.jar");
    direct(&jar, "log4j2.xml", &vec![b'x'; 128 * 1024 + 1]);
    let cancel = AtomicBool::new(false);
    assert_eq!(
        LoggerProfile::load(&repository, &scope, &cancel)
            .unwrap()
            .source(),
        LoggerProfileSource::AppFallback
    );
    #[cfg(unix)]
    {
        fs::remove_file(&jar).unwrap();
        let other = area.dir("other");
        direct(&other.join("other.jar"), "log4j2.xml", PAPER_XML.as_bytes());
        std::os::unix::fs::symlink(other.join("other.jar"), &jar).unwrap();
        assert_eq!(
            LoggerProfile::load(&repository, &scope, &cancel)
                .unwrap()
                .source(),
            LoggerProfileSource::AppFallback
        );
    }
}

#[test]
fn proven_throwable_scope_colors_only_recognized_following_java_stack() {
    let palette = config::log4j_xml(PAPER_XML).unwrap();
    assert!(palette.covers_throwable);
    let profile = LoggerProfile {
        palette,
        evidence: None,
    };
    let lines = [
        "[21:02:03] [Server thread/ERROR]: событие",
        "java.lang.IllegalStateException: diagnostic",
        "\tat com.example.Server.run(Server.java:12) ~[server.jar:?]",
        "\tat java.base@21/java.lang.Thread.run(Thread.java:1)",
        "Caused by: com.example.WorldError: diagnostic",
        "\tSuppressed: java.io.IOException: detail",
        "\t... 10 more",
        "\t... 2 common frames omitted",
        "ordinary multiline continuation mentioning ERROR",
        "\tat com.example.Unrelated.run(File.java:20)",
        "[21:02:04] [Worker-Main/INFO]: ERROR mentioned, not a severity",
        "java.lang.IllegalStateException: not attached to colored event",
        "[21:02:05 WARN]: actual warning",
        "SomeException: warning diagnostic",
        "\t  at home",
        "\tat com.example.Unrelated.run(File.java:20)",
        "[21:02:06] [Worker/FATAL]: actual fatal",
        "\tat com.example.Server.run(Server.java:12)",
        "[21:02:07 SEVERE]: actual severe",
        "\t... 1 more",
        "[21:02:08] [Worker/error]: case insensitive header",
        "Caused by: java.lang.Exception",
        "[21:02:09] [Worker/INFO]: next event",
        "\tat com.example.Unrelated.run(File.java:20)",
    ];
    let text = lines.join("\r\n");
    let hits: Vec<_> = profile
        .paint_ranges(&text)
        .map(|(range, style)| (&text[range], style))
        .collect();
    let red = SeverityStyle::ansi(1, true);
    let yellow = SeverityStyle::ansi(3, true);
    let expected = [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 16, 17, 18, 19, 20, 21]
        .into_iter()
        .map(|i| (lines[i], if matches!(i, 12 | 13) { yellow } else { red }))
        .collect::<Vec<_>>();
    assert_eq!(hits, expected);
    // Даже повторный вызов для следующей страницы того же профиля начинается
    // без доказанного предшествующего события.
    let another_page =
        "\tat java.base/java.lang.Thread.run(Thread.java:1)\nCaused by: java.lang.Exception";
    assert!(profile.paint_ranges(another_page).next().is_none());
    assert!(profile.paint_ranges("ERROR: text").next().is_none());
}

#[test]
fn only_full_throwable_inside_agreed_line_pattern_proves_continuation() {
    let without = PAPER_XML.replace("%xEx{full}", "");
    let variants = [
        without,
        PAPER_XML.replace("%xEx{full}", "%xEx{none}"),
        PAPER_XML.replacen("%xEx{full}", "", 1), // one selector does not color throwable
        xml_console("%highlight{[%d{HH:mm:ss} %level]: %msg%n}%xEx{full}"),
    ];
    let text =
        "[21:02:03] [Server thread/ERROR]: event\n\tat com.example.Server.run(Server.java:12)";
    for xml in variants {
        let palette = config::log4j_xml(&xml).unwrap();
        assert!(!palette.covers_throwable);
        let profile = LoggerProfile {
            palette,
            evidence: None,
        };
        assert_eq!(profile.paint_ranges(text).count(), 1);
    }
    let xml = xml_console("%highlight{[%d{HH:mm:ss} %level]: %msg%n%xEx{full}}");
    let palette = config::log4j_xml(&xml).unwrap();
    assert!(palette.covers_throwable);
    let profile = LoggerProfile {
        palette,
        evidence: None,
    };
    assert_eq!(profile.paint_ranges(text).count(), 2);
    assert_eq!(LoggerProfile::fallback().paint_ranges(text).count(), 1);
}

#[test]
fn stack_frames_require_method_owner_and_conventional_java_location() {
    for line in [
        "\tat com.example.Server.run(Server.java:12) ~[server.jar:?]",
        "\tat java.base@21/java.lang.Thread.run(Native Method)",
        "\tat app//pkg.Main.main(Unknown Source)",
        "\tat a.b(SourceFile:123)",
        "\tat a.b(SourceFile)",
        "\tat sample.KotlinKt.run(Kotlin.kt:3)",
        "\tat sample.Scala.run(Scala.scala)",
        "\tat sample.Hidden$$Lambda/0x0000.run(Unknown Source)",
    ] {
        assert!(header::throwable_line(line), "{line}");
    }
    for line in [
        "\tat .(anything)",
        "\tat a.b(not a stack frame)",
        "\tat a.b(anything)",
        "\tat a.(SourceFile)",
        "\tat .b(SourceFile)",
        "\tat a..b(SourceFile)",
        "\tat a.b(File.java:-1)",
        "\tat a.b(File.java:0)",
        "\tat a.b(File.java:abc)",
    ] {
        assert!(!header::throwable_line(line), "{line}");
    }
}
