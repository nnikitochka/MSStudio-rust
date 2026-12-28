//! Custom region comments. Only language-proven standalone comment tokens
//! are passed by callers; quoted strings and continued Properties values are
//! never interpreted as region directives.
use super::{FoldBuilder, FoldKind, FoldLabel, MAX_FOLD_REGIONS, excerpt};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug)]
pub enum CommentSyntax {
    Hash,
    Property,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    VisualStudio,
    NetBeans,
}

#[derive(Default)]
pub struct CustomRegions {
    stack: Vec<(Marker, usize, Arc<str>)>,
    limited: bool,
}
impl CustomRegions {
    /// Закрываем область достоверности, не сбрасывая ограничение бюджета.
    pub fn interrupt(&mut self) {
        self.stack.clear();
    }

    pub fn comment(
        &mut self,
        source: &str,
        range: Range<usize>,
        style: CommentSyntax,
        folds: &mut FoldBuilder,
    ) -> bool {
        if self.limited {
            return false;
        }
        let Some(comment) = source.get(range.clone()) else {
            return false;
        };
        // A trailing comment after a value must not hide arbitrary preceding
        // syntax on the same line. Accept standalone structural comments only.
        let line = source[..range.start]
            .rfind(['\n', '\r'])
            .map_or(0, |i| i + 1);
        if !source[line..range.start].trim().is_empty() {
            return false;
        }
        let body = match style {
            CommentSyntax::Hash => comment.strip_prefix('#'),
            CommentSyntax::Property => comment
                .strip_prefix('#')
                .or_else(|| comment.strip_prefix('!')),
        }
        .map(str::trim_start);
        let Some(body) = body else {
            return false;
        };
        // IDEA supports both providers. Require genuine marker boundaries (no
        // '# regions of interest' accident) and a matching kind at the end.
        if let Some(name) = body
            .strip_prefix("region")
            .filter(|name| name.is_empty() || name.starts_with(char::is_whitespace))
        {
            self.open(Marker::VisualStudio, range.start, name.trim());
            true
        } else if body
            .strip_prefix("endregion")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            self.close(Marker::VisualStudio, range.end, folds);
            true
        } else if let Some(tag) = body
            .strip_prefix("<editor-fold")
            .filter(|tail| tail.starts_with([' ', '\t', '>']))
            && let Some(tag) = tag.trim_end().strip_suffix('>')
        {
            // Same desc="..." attribute as NetBeans provider, no XML parser,
            // no network interpretation, other attributes remain inert text.
            let description = tag
                .split_once("desc")
                .and_then(|(_, tail)| tail.trim_start().strip_prefix('='))
                .and_then(|value| value.trim_start().strip_prefix('"'))
                .and_then(|value| value.split_once('"'))
                .map_or("", |(value, _)| value);
            self.open(Marker::NetBeans, range.start, description.trim());
            true
        } else if body.trim_end() == "</editor-fold>" {
            self.close(Marker::NetBeans, range.end, folds);
            true
        } else {
            false
        }
    }

    fn open(&mut self, marker: Marker, start: usize, name: &str) {
        if self.stack.len() == MAX_FOLD_REGIONS {
            self.limited = true;
            self.stack.clear();
            return;
        }
        let label = if name.is_empty() {
            Arc::from("...")
        } else {
            excerpt(name, 120, 10)
        };
        self.stack.push((marker, start, label));
    }
    fn close(&mut self, marker: Marker, end: usize, folds: &mut FoldBuilder) {
        if self
            .stack
            .last()
            .is_some_and(|(kind, _, _)| *kind == marker)
            && let Some((_, start, label)) = self.stack.pop()
        {
            folds.push(start..end, FoldKind::Region, FoldLabel::Text(label));
        }
    }
}
