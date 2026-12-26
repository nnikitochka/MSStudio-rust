//! Fold only structures already established by the Markdown block/inline
//! model. Unsupported or literal syntax does not gain imaginary PSI nodes.
use std::ops::Range;

use super::{Base, Block, Display};
use crate::folding::{FoldBuilder, FoldIndex, FoldKind, FoldLabel, MarkdownLabel, excerpt};

pub(super) fn collect(
    source: &str,
    base: &Base,
    starts: &[u32],
    frontmatter: Option<usize>,
) -> FoldIndex {
    let mut collector = Collector {
        source,
        base,
        starts,
        folds: FoldBuilder::default(),
    };
    if let Some(end) = frontmatter {
        collector.add(0, end, FoldKind::FrontMatter, None, 30);
    }
    collector.headings();
    collector.blocks();
    collector.folds.finish(source)
}

struct Collector<'a> {
    source: &'a str,
    base: &'a Base,
    starts: &'a [u32],
    folds: FoldBuilder,
}

impl Collector<'_> {
    fn range(&self, line: usize) -> Range<usize> {
        let start = self.starts[line] as usize;
        let mut end = self
            .starts
            .get(line + 1)
            .map_or(self.source.len(), |&start| start as usize - 1);
        if end > start && self.source.as_bytes().get(end - 1) == Some(&b'\r') {
            end -= 1;
        }
        start..end
    }
    fn text(&self, line: usize) -> &str {
        &self.source[self.range(line)]
    }
    fn add(
        &mut self,
        first: usize,
        last: usize,
        kind: FoldKind,
        label: Option<MarkdownLabel>,
        limit: usize,
    ) {
        if first >= last {
            return;
        }
        let range = self.range(first).start..self.range(last).end;
        let sample = if matches!(kind, FoldKind::Heading) {
            self.text(first)
        } else {
            &self.source[range.clone()]
        };
        let text = excerpt(sample, limit, 5);
        let placeholder = match label {
            Some(label) => FoldLabel::Markdown {
                label,
                excerpt: text,
            },
            None => FoldLabel::Text(text),
        };
        self.folds.push(range, kind, placeholder);
    }

    fn headings(&mut self) {
        let mut stack: Vec<(usize, u8)> = Vec::new();
        let mut last = None;
        let lines = &self.base.lines;
        for (index, line) in lines.iter().enumerate() {
            if let Block::Heading(level) = line.block {
                while stack.last().is_some_and(|(_, old)| *old >= level) {
                    let (first, old) = stack.pop().expect("header stack");
                    if let Some(last) = last {
                        self.add(
                            first,
                            last,
                            FoldKind::Heading,
                            Some(MarkdownLabel::Heading(old)),
                            120,
                        );
                    }
                }
                stack.push((index, level));
            }
            if line.block != Block::Blank && !self.text(index).trim().is_empty() {
                last = Some(index);
            }
        }
        if let Some(last) = last {
            for (first, level) in stack {
                self.add(
                    first,
                    last,
                    FoldKind::Heading,
                    Some(MarkdownLabel::Heading(level)),
                    120,
                );
            }
        }
    }

    fn blocks(&mut self) {
        let mut i = 0;
        while i < self.base.lines.len() {
            let line = &self.base.lines[i];
            match line.block {
                Block::Fence => {
                    if let Some(group) = &line.fence_lines
                        && group.start as usize == i
                        && let Some(last) = (group.end as usize).checked_sub(1)
                        && last > i
                        && self.base.lines.get(last).is_some_and(|end| {
                            end.block == Block::Fence && end.fence_lines.as_ref() == Some(group)
                        })
                    {
                        self.add(i, last, FoldKind::Fence, None, 30);
                        i = last + 1;
                        continue;
                    }
                }
                Block::TableHeader => {
                    let end = self.run(i + 1, |block| {
                        matches!(block, Block::TableRule | Block::TableBody)
                    });
                    if end > i + 1 {
                        self.add(i, end - 1, FoldKind::Table, Some(MarkdownLabel::Table), 30);
                        for row in i..end {
                            self.links(row);
                        }
                        i = end;
                        continue;
                    }
                }
                Block::Quote => {
                    let end = self.run(i + 1, |block| block == Block::Quote);
                    self.add(i, end - 1, FoldKind::Quote, Some(MarkdownLabel::Quote), 30);
                    for row in i..end {
                        self.links(row);
                    }
                    i = end;
                    continue;
                }
                Block::List => {
                    let end = self.run(i + 1, |block| block == Block::List);
                    self.lists(i, end);
                    // Still collect proven inline link destinations in this run.
                    for row in i..end {
                        self.links(row);
                    }
                    i = end;
                    continue;
                }
                Block::Text => {
                    let end = self.run(i + 1, |block| block == Block::Text);
                    // A following literal Setext underline is intentionally not
                    // a recognized heading in the existing model.
                    if self
                        .base
                        .lines
                        .get(end)
                        .is_none_or(|line| line.block != Block::Literal)
                    {
                        self.add(i, end - 1, FoldKind::Paragraph, None, 30);
                    }
                    for row in i..end {
                        self.links(row);
                    }
                    i = end;
                    continue;
                }
                _ => {}
            }
            self.links(i);
            i += 1;
        }
    }

    fn run(&self, mut i: usize, matches: impl Fn(Block) -> bool) -> usize {
        while self
            .base
            .lines
            .get(i)
            .is_some_and(|line| matches(line.block))
        {
            i += 1;
        }
        i
    }

    fn list_type(&self, line: usize) -> (usize, bool) {
        let text = self.text(line);
        let indent = text.bytes().take_while(|&b| b == b' ').count();
        (
            indent,
            text.as_bytes().get(indent).is_some_and(u8::is_ascii_digit),
        )
    }

    fn lists(&mut self, start: usize, end: usize) {
        // The existing block model recognizes list markers only with 0..3
        // spaces of indentation. Respect those proven sublists; not an
        // indentation-based parser for ordinary paragraph/HTML/code lines.
        let mut group = start;
        while group < end {
            let (base, ordered) = self.list_type(group);
            let mut last = group + 1;
            while last < end {
                let (indent, kind) = self.list_type(last);
                if indent < base || (indent == base && kind != ordered) {
                    break;
                }
                last += 1;
            }
            let label = if ordered {
                MarkdownLabel::OrderedList
            } else {
                MarkdownLabel::UnorderedList
            };
            self.add(group, last - 1, FoldKind::List, Some(label), 30);
            for index in group..last.saturating_sub(1) {
                let (indent, _) = self.list_type(index);
                if self.list_type(index + 1).0 > indent {
                    let stop = (index + 1..last)
                        .find(|&row| self.list_type(row).0 <= indent)
                        .unwrap_or(last);
                    self.add(index, stop - 1, FoldKind::List, None, 30);
                }
            }
            group = last;
        }
    }

    fn links(&mut self, line: usize) {
        let start = self.range(line).start;
        let line_text = &self.source[self.range(line)];
        let spans = self.base.lines[line].spans.clone();
        for span in &self.base.spans[spans.start as usize..spans.end as usize] {
            if span.display != Display::Hidden {
                continue;
            }
            let range = span.bytes();
            // Inline parser emits this exact grouped hidden token after a
            // successfully recognized [label](destination) construction.
            if line_text
                .get(range.clone())
                .is_some_and(|text| text.starts_with("](") && text.ends_with(')'))
                && range.len() > 3
            {
                self.folds.push(
                    start + range.start + 2..start + range.end - 1,
                    FoldKind::Link,
                    FoldLabel::Fixed("..."),
                );
            }
        }
    }
}
