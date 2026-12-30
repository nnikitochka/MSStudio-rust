//! Представление проверенных данных языкового расширения в общих моделях.

use std::{ops::Range, sync::Arc};

use msstudio_editor::folding::{FoldBuilder, FoldKind, FoldLabel};
use msstudio_extensions::language::{Analysis as Results, Coverage, Hover, Severity};

pub use msstudio_extensions::language::HighlightRole;

use crate::syntax::{self, DiagnosticReason, Structure};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticKind {
    Error,
    Warning,
    Partial,
    ResourceLimit,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderDiagnostic {
    pub code: String,
    pub message: String,
}

#[derive(Debug)]
pub struct Analysis {
    pub syntax: syntax::Analysis<HighlightRole, DiagnosticKind>,
    hovers: Vec<Hover>,
}

impl Analysis {
    /// Вызывать только после проверки результата на той же ревизии текста.
    pub fn from_response(source: &str, data: Results) -> Self {
        let highlights = data
            .highlights
            .into_iter()
            .map(|highlight| syntax::Highlight {
                range: highlight.range.bytes(),
                kind: highlight.role,
            })
            .collect();
        let mut diagnostics: Vec<_> = data
            .diagnostics
            .into_iter()
            .map(|diagnostic| syntax::Diagnostic {
                range: diagnostic.range.bytes(),
                kind: match diagnostic.severity {
                    Severity::Error => DiagnosticKind::Error,
                    Severity::Warning => DiagnosticKind::Warning,
                },
                reason: Some(DiagnosticReason::Provider(Arc::new(ProviderDiagnostic {
                    code: diagnostic.code,
                    message: diagnostic.message,
                }))),
            })
            .collect();
        if data.coverage != Coverage::Complete {
            diagnostics.insert(
                0,
                syntax::Diagnostic {
                    range: 0..0,
                    kind: if data.coverage == Coverage::ResourceLimit {
                        DiagnosticKind::ResourceLimit
                    } else {
                        DiagnosticKind::Partial
                    },
                    reason: None,
                },
            );
        }
        let mut folds = FoldBuilder::default();
        for range in &data.folds {
            folds.push(range.bytes(), FoldKind::Region, FoldLabel::Fixed("…"));
        }
        let mut structure = Structure::from_inspected_ranges(
            data.folds
                .into_iter()
                .map(|range| (range.bytes(), false))
                .collect(),
            data.coverage == Coverage::Complete,
        );
        structure.set_folds(folds.finish(source));
        Self {
            syntax: syntax::Analysis {
                highlights,
                diagnostics,
                structure,
                ..Default::default()
            },
            hovers: data.hovers,
        }
    }

    pub fn unavailable(kind: DiagnosticKind) -> Self {
        let mut syntax = syntax::Analysis::default();
        syntax.diagnostics.push(syntax::Diagnostic {
            range: 0..0,
            kind,
            reason: None,
        });
        Self {
            syntax,
            hovers: Vec::new(),
        }
    }

    pub fn hover_at(&self, byte: usize) -> Option<&Hover> {
        let index = self
            .hovers
            .partition_point(|hover| hover.range.end as usize <= byte);
        self.hovers
            .get(index)
            .filter(|hover| hover.range.bytes().contains(&byte))
    }

    pub fn project_visuals(&self, before: &str, after: &str) -> Option<Self> {
        self.syntax
            .project_highlights(
                before,
                after,
                |kind| matches!(kind, HighlightRole::Text | HighlightRole::Number),
                |kind| kind,
            )
            .map(|syntax| Self {
                syntax,
                hovers: Vec::new(),
            })
    }

    pub fn bytes(&self) -> usize {
        self.syntax.bytes()
            + self.hovers.capacity() * size_of::<Hover>()
            + self
                .hovers
                .iter()
                .map(|item| {
                    item.title.capacity() + item.detail.capacity() + item.documentation.capacity()
                })
                .sum::<usize>()
            + self
                .syntax
                .diagnostics
                .iter()
                .filter_map(|diagnostic| match &diagnostic.reason {
                    Some(DiagnosticReason::Provider(data)) => Some(
                        size_of::<ProviderDiagnostic>()
                            + data.code.capacity()
                            + data.message.capacity(),
                    ),
                    _ => None,
                })
                .sum::<usize>()
    }

    pub fn selection_ranges(
        &self,
        offset: usize,
    ) -> impl Iterator<Item = (Range<usize>, bool)> + '_ {
        self.syntax.selection_ranges(offset)
    }
}
