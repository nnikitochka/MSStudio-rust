//! Временное представление для грамматики; ни один байт документа не меняем.

use std::{borrow::Cow, ops::Range};

use super::ScriptKind;

pub(super) struct Source<'a> {
    text: Cow<'a, str>,
    bom: usize,
    /// Смещения изъятых CR в нормализованном тексте (только Bash).
    cr: Vec<usize>,
    /// Виртуальный LF Batch не участвует в позициях редактора.
    real_end: usize,
}

impl<'a> Source<'a> {
    pub(super) fn new(original: &'a str, kind: ScriptKind) -> Self {
        let text = original.strip_prefix('\u{feff}').unwrap_or(original);
        let bom = original.len() - text.len();
        let mut cr = Vec::new();
        let mut text = if kind == ScriptKind::Shell && text.contains("\r\n") {
            let mut out = String::with_capacity(text.len());
            let mut parts = text.split("\r\n").peekable();
            while let Some(part) = parts.next() {
                out.push_str(part);
                if parts.peek().is_some() {
                    cr.push(out.len());
                    out.push('\n');
                }
            }
            Cow::Owned(out)
        } else {
            Cow::Borrowed(text)
        };
        let real_end = text.len();
        if kind == ScriptKind::Batch && !text.is_empty() && !text.ends_with('\n') {
            text.to_mut().push('\n');
        }
        Self {
            text,
            bom,
            cr,
            real_end,
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn original_range(&self, range: Range<usize>) -> Range<usize> {
        let start = range.start.min(self.real_end);
        let end = range.end.min(self.real_end);
        // Захват перед LF заканчивается до удалённого CR; захват с самого
        // LF начинается после него. Внутренние CR остаются между границами.
        let original_start = self.bom + start + self.cr.partition_point(|&cr| cr <= start);
        let original_end = self.bom + end + self.cr.partition_point(|&cr| cr < end);
        original_start..original_end.max(original_start)
    }
}
