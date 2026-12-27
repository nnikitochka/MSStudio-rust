use crate::syntax::HighlightError;

use super::{
    ScriptHighlightKind::Escape,
    inspection::{Spans, highlight},
};

/// Bash хранит escapes внутри лексем word/string_content, а не в отдельных
/// узлах. Сканируем только подтверждённые грамматикой текстовые лексемы.
pub(super) fn inspect(
    kind: &str,
    text: &str,
    offset: usize,
    spans: &mut Spans,
) -> Result<(), HighlightError> {
    if !matches!(kind, "word" | "string_content" | "ansi_c_string") {
        return Ok(());
    }
    let mut chars = text.char_indices();
    while let Some((at, ch)) = chars.next() {
        if ch != '\\' {
            continue;
        }
        let Some((next, ch)) = chars.next() else {
            break;
        };
        // В двойных кавычках \q остаётся буквальным, а не escape.
        if kind != "string_content" || matches!(ch, '$' | '`' | '"' | '\\' | '\n') {
            highlight(spans, offset + at..offset + next + ch.len_utf8(), Escape)?;
        }
    }
    Ok(())
}
