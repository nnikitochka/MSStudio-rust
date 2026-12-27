use std::ops::Range;

/// Позиция каждого начала строки компактна: рабочий текст ограничен 1 МиБ.
pub(super) struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub(super) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(Self::newlines(text, 0));
        Self { starts }
    }

    fn newlines(text: &str, offset: usize) -> impl Iterator<Item = u32> + '_ {
        text.bytes()
            .enumerate()
            .filter(|&(_, byte)| byte == b'\n')
            .map(move |(i, _)| (offset + i + 1) as u32)
    }

    pub(super) fn len(&self) -> usize {
        self.starts.len()
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.starts.capacity() * size_of::<u32>()
    }

    fn upper_bound(&self, byte: usize) -> usize {
        self.starts.partition_point(|&start| start as usize <= byte)
    }

    pub(super) fn line_at(&self, byte: usize) -> usize {
        self.upper_bound(byte) - 1
    }

    pub(super) fn line_range(&self, line: usize, text_len: usize) -> Option<Range<usize>> {
        let start = *self.starts.get(line)? as usize;
        let end = self
            .starts
            .get(line + 1)
            .map_or(text_len, |&next| next as usize - 1);
        Some(start..end)
    }

    pub(super) fn count_newlines(&self, range: &Range<usize>) -> usize {
        self.upper_bound(range.end) - self.upper_bound(range.start)
    }

    pub(super) fn replace_one(&mut self, text: &mut String, range: Range<usize>, value: &str) {
        let from = self.upper_bound(range.start);
        let to = self.upper_bound(range.end);
        let after = range.start + value.len();
        if after != range.end {
            for start in &mut self.starts[to..] {
                *start = (*start as usize - range.end + after) as u32;
            }
        }
        drop(
            self.starts
                .splice(from..to, Self::newlines(value, range.start)),
        );
        text.replace_range(range, value);
    }

    pub(super) fn rebuilt<'a>(
        &self,
        text: &str,
        edits: impl Iterator<Item = (Range<usize>, &'a str)>,
        size: usize,
    ) -> (String, Self) {
        // Один проход по оставшимся фрагментам,
        // без повторного сдвига суффикса строки и индекса на каждую каретку.
        let mut result = String::with_capacity(size);
        let mut starts = vec![0];
        let mut source = 0;
        let mut line = 1;
        for (range, value) in edits {
            while line < self.starts.len() && self.starts[line] as usize <= range.start {
                starts.push((result.len() + self.starts[line] as usize - source) as u32);
                line += 1;
            }
            result.push_str(&text[source..range.start]);
            starts.extend(Self::newlines(value, result.len()));
            result.push_str(value);
            source = range.end;
            while line < self.starts.len() && self.starts[line] as usize <= source {
                line += 1;
            }
        }
        starts.extend(
            self.starts[line..]
                .iter()
                .map(|&start| (result.len() + start as usize - source) as u32),
        );
        result.push_str(&text[source..]);
        debug_assert_eq!(result.len(), size);
        (result, Self { starts })
    }
}
