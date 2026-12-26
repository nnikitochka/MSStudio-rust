//! Палитра уровней журнала: статическое происхождение и разметка только текста.
use std::{
    ops::Range,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use super::{LogError, LogScope, ProjectRepository};

mod config;
mod header;
mod source;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Severity {
    pub(super) fn parse(value: &str) -> Option<Self> {
        [
            ("TRACE", Self::Trace),
            ("FINEST", Self::Trace),
            ("DEBUG", Self::Debug),
            ("FINE", Self::Debug),
            ("FINER", Self::Debug),
            ("CONFIG", Self::Debug),
            ("INFO", Self::Info),
            ("WARN", Self::Warn),
            ("WARNING", Self::Warn),
            ("ERROR", Self::Error),
            ("SEVERE", Self::Error),
            ("FATAL", Self::Fatal),
        ]
        .into_iter()
        .find_map(|(name, level)| value.eq_ignore_ascii_case(name).then_some(level))
    }
}

/// Индекс терминальной палитры или буквальный RGB из конфигурации.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoggerColor {
    Ansi(u8),
    Rgb([u8; 3]),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SeverityStyle {
    pub foreground: Option<LoggerColor>,
    pub background: Option<LoggerColor>,
    pub bold: bool,
    pub dim: bool,
    pub underline: bool,
    pub reverse: bool,
}

impl SeverityStyle {
    const fn ansi(index: u8, bold: bool) -> Self {
        Self {
            foreground: Some(LoggerColor::Ansi(index)),
            background: None,
            bold,
            dim: false,
            underline: false,
            reverse: false,
        }
    }

    fn visible(self) -> Option<Self> {
        (self != Self::default()).then_some(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeverityTarget {
    Level,
    Message,
    LevelAndMessage,
    Line,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoggerProfileSource {
    /// Буквальная конфигурация Console аппендера из JAR, не runtime-интроспекция.
    Log4j2,
    TerminalConsoleAppender,
    Logback,
    /// SimpleFormatter не задаёт палитру. Используются цвета приложения.
    JulFallback,
    /// Палитра не найдена или неоднозначна; это цвета приложения, не JAR.
    AppFallback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Palette {
    source: LoggerProfileSource,
    target: SeverityTarget,
    covers_throwable: bool,
    styles: [Option<SeverityStyle>; 6],
}

impl Palette {
    const fn terminal() -> Self {
        Self {
            source: LoggerProfileSource::TerminalConsoleAppender,
            target: SeverityTarget::Line,
            covers_throwable: false,
            styles: [
                None,
                None,
                None,
                Some(SeverityStyle::ansi(3, true)),
                Some(SeverityStyle::ansi(1, true)),
                Some(SeverityStyle::ansi(1, true)),
            ],
        }
    }

    const fn fallback(source: LoggerProfileSource) -> Self {
        Self {
            source,
            target: SeverityTarget::Level,
            covers_throwable: false,
            styles: [
                Some(SeverityStyle::ansi(8, false)),
                Some(SeverityStyle::ansi(8, false)),
                None,
                Some(SeverityStyle::ansi(11, false)),
                Some(SeverityStyle::ansi(9, true)),
                Some(SeverityStyle::ansi(9, true)),
            ],
        }
    }

    const fn log4j_default(target: SeverityTarget) -> Self {
        Self {
            source: LoggerProfileSource::Log4j2,
            target,
            covers_throwable: false,
            styles: [
                Some(SeverityStyle::ansi(0, false)),
                Some(SeverityStyle::ansi(6, false)),
                Some(SeverityStyle::ansi(2, false)),
                Some(SeverityStyle::ansi(3, false)),
                Some(SeverityStyle::ansi(1, true)),
                Some(SeverityStyle::ansi(1, true)),
            ],
        }
    }

    const fn logback(target: SeverityTarget, as_log4j_style: bool) -> Self {
        Self {
            source: if as_log4j_style {
                LoggerProfileSource::Log4j2
            } else {
                LoggerProfileSource::Logback
            },
            target,
            covers_throwable: false,
            styles: [
                None,
                None,
                Some(SeverityStyle::ansi(4, false)),
                Some(SeverityStyle::ansi(1, false)),
                Some(SeverityStyle::ansi(1, true)),
                if as_log4j_style {
                    Some(SeverityStyle::ansi(1, true))
                } else {
                    None
                },
            ],
        }
    }
}

#[derive(Clone, Debug)]
pub struct LoggerProfile {
    palette: Palette,
    evidence: Option<source::Evidence>,
}

impl LoggerProfile {
    pub fn fallback() -> Self {
        Self {
            palette: Palette::fallback(LoggerProfileSource::AppFallback),
            evidence: None,
        }
    }

    pub fn source(&self) -> LoggerProfileSource {
        self.palette.source
    }

    /// Относительный путь подтверждённого источника в сборке (не имя из лога).
    pub fn source_jar(&self) -> Option<&Path> {
        self.evidence
            .as_ref()
            .and_then(source::Evidence::source_jar)
    }

    pub fn style(&self, severity: Severity) -> Option<SeverityStyle> {
        self.palette.styles[severity as usize]
    }

    pub fn target(&self) -> SeverityTarget {
        self.palette.target
    }

    /// Повторное использование разрешено только для прежней привязки и тех же
    /// физических файлов. Вызывать на worker, не в построении UI-модели.
    pub fn is_current(&self, scope: &LogScope) -> bool {
        self.evidence
            .as_ref()
            .is_some_and(|evidence| evidence.is_current(scope))
    }

    pub fn load(
        projects: &ProjectRepository,
        scope: &LogScope,
        cancel: &AtomicBool,
    ) -> Result<Self, LogError> {
        let binding = || {
            projects.with_project(&scope.project, |project| {
                project.check_binding(&scope.binding)
            })
        };
        binding()?;
        check_cancel(cancel)?;
        let profile = source::resolve(scope, cancel);
        check_cancel(cancel)?;
        binding()?;
        Ok(profile.unwrap_or_else(Self::fallback))
    }

    /// Independent snapshot of ordinary physical text (including old callers).
    pub fn paint_ranges<'a>(
        &'a self,
        text: &'a str,
    ) -> impl Iterator<Item = (Range<usize>, SeverityStyle)> + 'a {
        let mut offset = 0;
        self.paint_physical_ranges(
            text,
            text.split_inclusive('\n').map(move |line| {
                let start = offset;
                offset += line.len();
                start..offset
            }),
        )
    }

    /// The display projection may emit a MiniMessage newline which is NOT a
    /// new stored log record. The caller supplies real physical line ranges
    /// projected to visible bytes, optionally with bounded preceding context.
    /// A recognized stack trace inherits only a proven preceding severity.
    pub fn paint_physical_ranges<'a>(
        &'a self,
        text: &'a str,
        lines: impl Iterator<Item = Range<usize>> + 'a,
    ) -> impl Iterator<Item = (Range<usize>, SeverityStyle)> + 'a {
        let mut continuation = None;
        lines.filter_map(move |range| {
            let start = range.start;
            let line = text.get(range)?.trim_end_matches(['\r', '\n']);
            let (range, style) = if let Some(level) =
                header::classify(line, self.source() == LoggerProfileSource::JulFallback)
            {
                let style = self.style(level.severity);
                continuation = if self.palette.covers_throwable
                    && matches!(
                        level.severity,
                        Severity::Warn | Severity::Error | Severity::Fatal
                    ) {
                    style
                } else {
                    None
                };
                let range = match self.palette.target {
                    SeverityTarget::Level => level.token,
                    SeverityTarget::Message => level.message..line.len(),
                    SeverityTarget::LevelAndMessage => level.token.start..line.len(),
                    SeverityTarget::Line => 0..line.len(),
                };
                (range, style?)
            } else if let Some(style) = continuation
                && header::throwable_line(line)
            {
                (0..line.len(), style)
            } else {
                continuation = None;
                return None;
            };
            (!range.is_empty()).then_some((start + range.start..start + range.end, style))
        })
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), LogError> {
    if cancel.load(Ordering::Relaxed) {
        Err(LogError::Cancelled)
    } else {
        Ok(())
    }
}
