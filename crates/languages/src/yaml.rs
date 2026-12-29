//! Анализ текста YAML без доступа к файлам, UI и хранилищу проекта.

mod completion;
mod cst;
mod highlight;
pub(crate) mod literal_value;
mod reason;
mod scalars;
mod validate;

pub use completion::{
    YamlKeyCompletionContext, YamlMaterialValueContext, YamlValueCompletionContext,
    key_completion_context, material_value_context, resource_value_completion_prefix,
    schema_key_completion_prefix, value_completion_context, value_completion_prefix,
};
pub use reason::YamlDiagnosticReason;
pub use scalars::{YamlScalarValue, scalar_values};

use std::time::Instant;

use crate::syntax::{
    Analysis, Diagnostic, Highlight, HighlightError, MAX_SOURCE_BYTES, PHASE_BUDGET,
};

pub type YamlAnalysis = Analysis<YamlHighlightKind, YamlDiagnosticKind>;
pub type YamlHighlight = Highlight<YamlHighlightKind>;
pub type YamlDiagnostic = Diagnostic<YamlDiagnosticKind>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YamlHighlightKind {
    Key,
    Quoted,
    Number,
    Plain,
    Comment,
    Tag,
    Anchor,
    Alias,
    Punctuation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YamlDiagnosticKind {
    Syntax,
    DuplicateKey,
    UnknownAlias,
    Extension,
    ExtensionPartial,
    /// Достигнут лимит анализа, а не обязательно обнаружена ошибка YAML.
    ResourceLimit,
    /// Движок не удалось инициализировать.
    Unavailable,
}

impl From<HighlightError> for YamlDiagnosticKind {
    fn from(error: HighlightError) -> Self {
        match error {
            HighlightError::ResourceLimit => Self::ResourceLimit,
            HighlightError::Unavailable => Self::Unavailable,
        }
    }
}

/// Запускает две независимые фазы: подсветку и проверку структуры.
/// Вызывать в рабочем потоке, не из функции отрисовки.
pub fn analyze(source: &str) -> YamlAnalysis {
    analyze_with_extension(source, None)
}

pub fn analyze_with_extension(
    source: &str,
    manifest: Option<&msstudio_extensions::Manifest>,
) -> YamlAnalysis {
    let mut result = YamlAnalysis::default();
    if source.len() > MAX_SOURCE_BYTES {
        result
            .diagnostics
            .push(global_diagnostic(YamlDiagnosticKind::ResourceLimit));
        return result;
    }

    let deadline = Instant::now() + PHASE_BUDGET;
    if let Some(manifest) = manifest {
        result.diagnostics = validate::validate_extension(source, deadline, manifest);
    } else if let Some(diagnostic) = validate::validate(source, deadline) {
        result.diagnostics.push(diagnostic);
    }

    match highlight::highlight(source, Instant::now() + PHASE_BUDGET) {
        Ok((highlights, structure, numbers)) => {
            result.highlights = highlights;
            result.structure = structure;
            if !result.diagnostics.iter().any(|d| {
                matches!(
                    d.kind,
                    YamlDiagnosticKind::ResourceLimit | YamlDiagnosticKind::Unavailable
                )
            }) {
                result.set_numeric_values(numbers);
            }
        }
        Err(kind) if !result.diagnostics.iter().any(|d| d.kind == kind) => {
            result.diagnostics.push(global_diagnostic(kind));
        }
        Err(_) => {}
    }
    if result.has_structure()
        && !result.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic.kind,
                YamlDiagnosticKind::ResourceLimit
                    | YamlDiagnosticKind::Unavailable
                    | YamlDiagnosticKind::Syntax
            )
        })
    {
        result.index_braces(source, YamlHighlightKind::Punctuation);
    }
    result
        .diagnostics
        .sort_by_key(|diagnostic| diagnostic.range.start);
    result
}

fn global_diagnostic(kind: YamlDiagnosticKind) -> YamlDiagnostic {
    YamlDiagnostic {
        range: 0..0,
        kind,
        reason: None,
    }
}

#[cfg(test)]
mod tests;
