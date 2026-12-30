use std::{ops::Range, sync::Arc};

use super::{LineIndex, Revision};

pub(super) struct Content {
    pub(super) text: String,
    pub(super) lines: LineIndex,
}

/// Неизменяемый вид одной ревизии для UI/фонового анализа. Клонирование
/// снимка не копирует документ; при следующей записи копия нужна только
/// пока кто-либо ещё держит предыдущий снимок.
#[derive(Clone)]
pub struct DocumentSnapshot {
    // Кроме монотонной ревизии для действий знаем точное состояние Undo/Redo.
    pub(super) state: u64,
    pub(super) content: Arc<Content>,
    pub(super) revision: Revision,
}

impl DocumentSnapshot {
    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn text(&self) -> &str {
        &self.content.text
    }

    pub fn line_count(&self) -> usize {
        self.content.lines.len()
    }

    /// От нуля, без завершающего LF; после последнего LF есть пустая строка.
    pub fn line_range(&self, line: usize) -> Option<Range<usize>> {
        let text = self.text();
        let mut range = self.content.lines.line_range(line, text.len())?;
        // В read-only снимке CRLF — один визуальный разделитель,
        // хотя индекс/выделение/копирование продолжают адресовать оба байта.
        if range.end > range.start
            && text.as_bytes().get(range.end) == Some(&b'\n')
            && text.as_bytes().get(range.end - 1) == Some(&b'\r')
        {
            range.end -= 1;
        }
        Some(range)
    }

    pub fn line_at(&self, byte: usize) -> Option<usize> {
        (byte <= self.text().len()).then(|| self.content.lines.line_at(byte))
    }

    pub(super) fn replace<'a>(
        &mut self,
        sequence: u64,
        mut edits: impl ExactSizeIterator<Item = (Range<usize>, &'a str)>,
        size: usize,
        exact_growth: bool,
    ) {
        if edits.len() == 1
            && (!exact_growth || size <= self.content.text.capacity())
            && let Some(content) = Arc::get_mut(&mut self.content)
        {
            let (range, value) = edits.next().expect("одна правка");
            content.lines.replace_one(&mut content.text, range, value);
        } else {
            // Даже удерживаемый рабочим потоком снимок не требует промежуточного
            // клона: итог строится непосредственно из заимствованного текста.
            let (text, lines) = self.content.lines.rebuilt(&self.content.text, edits, size);
            self.content = Arc::new(Content { text, lines });
        }
        self.revision.sequence = sequence;
    }
}
