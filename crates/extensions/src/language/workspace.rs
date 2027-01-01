//! Ограниченные факты одного снимка: провайдер не назначает документу путь
//! или идентификатор. Переходы связывает с файлами только владелец проекта.

use super::*;

pub const MAX_FUNCTION_DECLARATIONS: usize = 512;
pub const MAX_FUNCTION_CALLS: usize = 2048;
pub const MAX_FUNCTION_PARAMETERS: usize = 48;
pub const MAX_FUNCTION_NAME: usize = 192;
pub const MAX_FUNCTION_TYPE: usize = 96;
pub const MAX_FUNCTION_SIGNATURE: usize = 384;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionPolicy {
    pub local: bool,
    pub overloads: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionParameter {
    pub kind: String,
    pub optional: bool,
    pub multiple: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionDeclaration {
    pub name: String,
    pub range: Span,
    pub local: bool,
    pub parameters: Vec<FunctionParameter>,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionCall {
    pub line: u32,
    pub column: u32,
    pub name: String,
    pub range: Span,
    /// Пустая строка обозначает выражение, чей тип статически не доказан.
    pub arguments: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentSymbols {
    pub declarations: Vec<FunctionDeclaration>,
    pub calls: Vec<FunctionCall>,
    /// Возможна ли пропущенная декларация (включая заголовки с options).
    pub declarations_complete: bool,
    /// Полнота статических фактов, а не утверждение о runtime-регистрациях.
    pub complete: bool,
    pub policy: FunctionPolicy,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionInsertion {
    pub range: Span,
    pub prefix: String,
    pub append_parenthesis: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCompletion {
    pub completion: Option<Completion>,
    pub function_insertion: Option<FunctionInsertion>,
}

impl DocumentSymbols {
    pub(super) fn validate(&self, source: &str) -> Result<(), ProtocolError> {
        if self.declarations.len() > MAX_FUNCTION_DECLARATIONS
            || self.calls.len() > MAX_FUNCTION_CALLS
        {
            return Err(ProtocolError::ResourceLimit);
        }
        let bounded = |s: &str, max: usize| s.len() <= max && !s.chars().any(char::is_control);
        let name_at = |name: &str, span: Span| {
            !name.trim().is_empty()
                && bounded(name, MAX_FUNCTION_NAME)
                && source.get(span.bytes()) == Some(name)
        };
        let mut previous = 0;
        for declaration in &self.declarations {
            if declaration.range.start < previous
                || !name_at(&declaration.name, declaration.range)
                || declaration.local && !self.policy.local
                || declaration.signature.is_empty()
                || !bounded(&declaration.signature, MAX_FUNCTION_SIGNATURE)
                || declaration.parameters.len() > MAX_FUNCTION_PARAMETERS
                || declaration
                    .parameters
                    .iter()
                    .any(|p| p.kind.is_empty() || !bounded(&p.kind, MAX_FUNCTION_TYPE))
            {
                return Err(ProtocolError::InvalidData);
            }
            previous = declaration.range.end;
        }
        previous = 0;
        let (mut cursor, mut line, mut column) = (0, 0, 0);
        for call in &self.calls {
            if call.range.start < previous
                || !name_at(&call.name, call.range)
                || call.arguments.len() > MAX_FUNCTION_PARAMETERS
                || call
                    .arguments
                    .iter()
                    .any(|arg| !bounded(arg, MAX_FUNCTION_TYPE))
            {
                return Err(ProtocolError::InvalidData);
            }
            for (offset, ch) in source[cursor..call.range.start as usize].char_indices() {
                match ch {
                    '\r' => {
                        line += 1;
                        column = 0;
                    }
                    '\n' => {
                        if cursor + offset == 0 || source.as_bytes()[cursor + offset - 1] != b'\r' {
                            line += 1;
                        }
                        column = 0;
                    }
                    _ => column += 1,
                }
            }
            cursor = call.range.start as usize;
            if call.line != line || call.column != column {
                return Err(ProtocolError::InvalidData);
            }
            previous = call.range.end;
        }
        Ok(())
    }
}

/// Возвращает единственную доказанную цель. Не ранжирует динамические
/// выражения или неописанные пользовательские преобразования по догадке.
pub fn resolve_function<D: Eq + ?Sized>(
    call: &FunctionCall,
    declarations: &[(&D, &FunctionDeclaration)],
    current: &D,
    policy: FunctionPolicy,
) -> Option<usize> {
    let named = || {
        declarations
            .iter()
            .enumerate()
            .filter(|(_, (_, d))| d.name == call.name)
    };
    let local_exists = |fits: &dyn Fn(&FunctionDeclaration) -> bool| {
        policy.local && named().any(|(_, (doc, d))| d.local && *doc == current && fits(d))
    };
    let fits = |d: &FunctionDeclaration| {
        let count = call.arguments.len();
        if policy.overloads && d.parameters.len() == 1 && d.parameters[0].multiple {
            return true;
        }
        let minimum = d.parameters.iter().filter(|p| !p.optional).count();
        count >= minimum
            && (count <= d.parameters.len() || d.parameters.len() == 1 && d.parameters[0].multiple)
    };
    let local = if policy.overloads {
        local_exists(&fits)
    } else {
        local_exists(&|_| true)
    };
    let visible =
        || named().filter(|(_, (doc, d))| d.local == local && (!d.local || *doc == current));
    if !policy.overloads && visible().take(2).count() != 1 {
        return None;
    }
    let mut candidates = visible().filter(|(_, (_, d))| fits(d));
    let (first, (_, first_decl)) = candidates.next()?;
    if candidates.next().is_none() {
        let alternate_scope =
            local && policy.overloads && named().any(|(_, (_, d))| !d.local && fits(d));
        let known_match = call.arguments.iter().enumerate().all(|(index, arg)| {
            let param = if first_decl.parameters.len() == 1 && first_decl.parameters[0].multiple {
                first_decl.parameters.first()
            } else {
                first_decl.parameters.get(index)
            };
            param.is_some_and(|p| {
                p.kind == *arg || p.kind == "object" || arg.is_empty() && !alternate_scope
            })
        });
        // Установленные аддоны могут добавлять конвертеры. При неподтверждённом
        // переходе между типами нельзя ни выбирать эту цель, ни исключать её.
        return known_match.then_some(first);
    }
    // Не моделируем приоритет массивов и точный JVM-класс числового литерала.
    // При смешении этих семейств статических данных недостаточно для перехода.
    if visible().any(|(_, (_, d))| {
        fits(d)
            && (d.parameters.len() == 1 && d.parameters[0].multiple
                || d.parameters.iter().zip(&call.arguments).any(|(p, a)| {
                    a == "number"
                        && matches!(
                            p.kind.as_str(),
                            "integer" | "long" | "double" | "float" | "byte" | "short"
                        )
                }))
    }) {
        return None;
    }
    let mut exact = visible().filter(|(_, (_, d))| {
        fits(d)
            && d.parameters
                .iter()
                .zip(&call.arguments)
                .all(|(param, arg)| arg.is_empty() || !param.multiple && &param.kind == arg)
    });
    let (index, _) = exact.next()?;
    exact.next().is_none().then_some(index)
}
