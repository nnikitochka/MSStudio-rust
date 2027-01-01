use std::ops::Range;

use crate::{
    Diagnostic, DiagnosticKind, DiagnosticReason as R, MAX_DIAGNOSTICS, MAX_LEVEL, MAX_LINES,
    MAX_SOURCE_BYTES, Symbol, SymbolKind,
    lexer::{Line, Token, TokenKind, lex_line, physical_lines},
    profile::LineDialect,
};

const MAX_TOKENS: usize = 32_768;
const MAX_SYMBOLS: usize = 2048;
const MAX_SYMBOL_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Block {
    Event,
    Function,
    Command,
    Trigger,
    Options,
    Variables,
    Aliases,
    If,
    ElseIf,
    Then,
    Else,
    Loop,
    Other,
}

impl Block {
    pub fn data(self) -> bool {
        matches!(self, Self::Options | Self::Variables | Self::Aliases)
    }

    pub fn code(self) -> bool {
        matches!(
            self,
            Self::Event
                | Self::Function
                | Self::Trigger
                | Self::If
                | Self::ElseIf
                | Self::Then
                | Self::Else
                | Self::Loop
        )
    }
}

#[derive(Debug)]
pub(crate) struct Row {
    pub line: Line,
    pub parent: Option<usize>,
    pub block: Option<Block>,
    pub end: usize,
    pub structural: bool,
    pub continuation: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Document {
    pub rows: Vec<Row>,
    pub diagnostics: Vec<Diagnostic>,
    pub symbols: Vec<Symbol>,
    pub limited: bool,
    pub uncertain_block_comments: bool,
}

impl Document {
    #[cfg(test)]
    pub fn read(source: &str, dialect: LineDialect) -> Self {
        Self::read_with(source, dialect, false)
    }

    pub fn for_profile(source: &str, profile: &crate::Profile) -> Self {
        Self::read_with(
            source,
            profile.line_dialect(),
            crate::workspace::policy(profile).local,
        )
    }

    fn read_with(source: &str, dialect: LineDialect, local_functions: bool) -> Self {
        let mut doc = Self::default();
        if source.len() > MAX_SOURCE_BYTES {
            doc.limited = true;
            return doc;
        }
        let mut tokens = 0;
        let mut active: Vec<usize> = Vec::new();
        let mut indentation = None;
        let mut last_child = [None; MAX_LEVEL + 1];
        let mut continued = false;
        let mut block_comment = false;
        let mut paired_markers = if dialect == LineDialect::Unknown {
            // В неизвестной версии один заголовок "###" может быть
            // обычным комментарием старого синтаксиса.
            let markers = physical_lines(source)
                .filter(|range| source[range.clone()].trim() == "###")
                .count();
            doc.uncertain_block_comments = markers != 0;
            markers / 2 * 2
        } else {
            0
        };
        for range in physical_lines(source) {
            if doc.rows.len() == MAX_LINES || tokens >= MAX_TOKENS {
                doc.limited = true;
                break;
            }
            let marker = (dialect == LineDialect::QuotedHash || paired_markers > 0)
                && source[range.clone()].trim() == "###";
            if marker && dialect == LineDialect::Unknown {
                paired_markers -= 1;
            }
            if marker || block_comment {
                if marker {
                    block_comment = !block_comment;
                }
                let parent = active.last().copied();
                let end = range.end;
                doc.rows.push(Row {
                    line: Line {
                        indent: range.start..range.start,
                        code: range.start..range.start,
                        comment: Some(range.clone()),
                        tokens: Vec::new(),
                        range,
                    },
                    parent,
                    block: None,
                    end,
                    structural: true,
                    continuation: false,
                });
                continue;
            }
            let Some(line) = lex_line(source, range, dialect) else {
                doc.limited = true;
                break;
            };
            tokens += line.tokens.len();
            let index = doc.rows.len();
            let indent = line.indent.len();
            if line.code.is_empty() {
                let parent = active
                    .iter()
                    .rfind(|&&ancestor| doc.rows[ancestor].line.indent.len() < indent)
                    .copied();
                let end = line.range.end;
                doc.rows.push(Row {
                    line,
                    parent,
                    block: None,
                    end,
                    structural: true,
                    continuation: continued,
                });
                continue;
            }

            let was_continuation = std::mem::replace(
                &mut continued,
                line.tokens.last().is_some_and(|token| {
                    token.kind == TokenKind::Word
                        && source[token.range.clone()]
                            .bytes()
                            .rev()
                            .take_while(|&b| b == b'\\')
                            .count()
                            % 2
                            == 1
                }),
            );
            if was_continuation {
                // Некоторые поколения поддерживают логические строки.
                // Без доказанного диалекта перенос не объявляем вложенным блоком.
                let end = line.code.end;
                doc.rows.push(Row {
                    line,
                    parent: active.last().copied(),
                    block: None,
                    end,
                    structural: false,
                    continuation: true,
                });
                continue;
            }

            while active
                .last()
                .is_some_and(|&ancestor| doc.rows[ancestor].line.indent.len() >= indent)
            {
                if let Some(ancestor) = active.pop() {
                    let end = doc.last_content_end(ancestor);
                    doc.rows[ancestor].end = end;
                }
            }

            let parent = active.last().copied();
            if indent == 0 {
                // Каждый верхнеуровневый блок имеет собственную единицу отступа.
                indentation = None;
            }
            let mut reason = None;
            let indent_bytes = source[line.indent.clone()].as_bytes();
            if let Some(first) = indent_bytes.first().copied() {
                if indent_bytes.iter().any(|&byte| byte != first) {
                    reason = Some(R::MixedIndentation);
                } else if active.is_empty() {
                    reason = Some(R::UnexpectedIndentation);
                } else {
                    let (unit, character) = *indentation.get_or_insert((indent, first));
                    if character != first || unit * active.len() != indent {
                        reason = Some(R::WrongIndentation);
                    }
                }
            }
            if active.len() >= MAX_LEVEL {
                doc.limited = true;
                break;
            }
            let depth = active.len();
            let block = line
                .section()
                .then(|| block_kind(source, &line, parent, &doc.rows, local_functions));
            let local_lexical_issue = line.has_issue();
            if let Some(reason) = reason {
                doc.report(line.indent.clone(), reason);
            } else {
                let predecessor = last_child[depth].and_then(|i: usize| doc.rows.get(i));
                let follows_if = predecessor.is_some_and(|r| {
                    r.parent == parent
                        && matches!(r.block, Some(Block::If | Block::ElseIf | Block::Then))
                });
                if matches!(block, Some(Block::Else | Block::ElseIf))
                    && !follows_if
                    && doc.is_confirmed_code(parent)
                {
                    doc.report(first_range(&line), R::UnexpectedElse);
                }
                last_child[depth] = Some(index);
                last_child[depth + 1] = None;
                if line.section() && !local_lexical_issue {
                    active.push(index);
                }
            }

            let end = line.code.end;
            doc.rows.push(Row {
                line,
                parent,
                block,
                end,
                structural: reason.is_none() && !local_lexical_issue,
                continuation: continued,
            });
        }
        if !doc.limited {
            for ancestor in active.into_iter().rev() {
                let end = doc.last_content_end(ancestor);
                doc.rows[ancestor].end = end;
            }
        }
        doc.collect_symbols(source);
        doc
    }

    pub fn row_at(&self, caret: usize) -> Option<&Row> {
        let index = self.rows.partition_point(|row| row.line.range.end < caret);
        self.rows
            .get(index)
            .filter(|row| row.line.range.start <= caret)
    }

    pub fn parent_kind(&self, row: &Row) -> Option<Block> {
        row.parent.and_then(|index| self.rows[index].block)
    }

    pub fn scope_start(&self, row: &Row) -> Option<usize> {
        let mut at = row.parent?;
        while let Some(parent) = self.rows[at].parent {
            at = parent;
        }
        Some(self.rows[at].line.code.start)
    }

    pub fn is_confirmed_code(&self, mut parent: Option<usize>) -> bool {
        while let Some(index) = parent {
            let row = &self.rows[index];
            if row.block.is_some_and(Block::data) || row.block == Some(Block::Other) {
                return false;
            }
            if row.block.is_some_and(Block::code) {
                return true;
            }
            parent = row.parent;
        }
        false
    }

    fn last_content_end(&self, ancestor: usize) -> usize {
        self.rows[ancestor..]
            .iter()
            .rev()
            .find(|row| !row.line.code.is_empty())
            .map_or(self.rows[ancestor].line.range.end, |row| row.line.range.end)
    }

    fn report(&mut self, range: Range<usize>, reason: R) {
        if self.diagnostics.len() < MAX_DIAGNOSTICS {
            self.diagnostics.push(Diagnostic {
                range,
                kind: if matches!(reason, R::WrongIndentation | R::UnexpectedIndentation) {
                    // Полная схема физических/логических строк версии может
                    // отличаться. Не делаем её предположение блокирующей ошибкой.
                    DiagnosticKind::Uncertain
                } else {
                    DiagnosticKind::Syntax
                },
                reason: Some(reason),
            });
        }
    }

    fn collect_symbols(&mut self, source: &str) {
        for row in &self.rows {
            if !row.structural {
                continue;
            }
            let tokens = &row.line.tokens;
            let declaration = if row.parent.is_none() && row.block == Some(Block::Function) {
                let Some(head) = function_head(source, &row.line, true) else {
                    continue;
                };
                let tokens = &tokens[head..];
                let Some(name) = tokens
                    .get(1)
                    .filter(|name| identifier(&source[name.range.clone()]))
                else {
                    continue;
                };
                if !tokens
                    .get(2)
                    .is_some_and(|token| &source[token.range.clone()] == "(")
                {
                    continue;
                }
                // Параметр функции уже является доступной локальной переменной.
                let scope = row.line.code.start..row.end;
                function_parameters(source, tokens, scope, &mut self.symbols);
                Some((SymbolKind::Function, name.range.clone(), 0..source.len()))
            } else if row.parent.is_none() && row.block == Some(Block::Command) {
                tokens
                    .get(1)
                    .filter(|name| source[name.range.clone()].starts_with('/'))
                    .map(|name| (SymbolKind::Command, name.range.clone(), 0..source.len()))
            } else if self.parent_kind(row) == Some(Block::Options) {
                let Some(separator) = tokens.iter().find(|token| token.kind == TokenKind::Colon)
                else {
                    continue;
                };
                let name = &source[row.line.code.start..separator.range.start];
                Some((
                    SymbolKind::Option,
                    row.line.code.start..row.line.code.start + name.trim_end().len(),
                    0..source.len(),
                ))
            } else if row.line.head(source).eq_ignore_ascii_case("set")
                && tokens
                    .get(2)
                    .is_some_and(|token| source[token.range.clone()].eq_ignore_ascii_case("to"))
                && tokens.len() > 3
                && self.is_confirmed_code(row.parent)
            {
                let Some(variable) = tokens
                    .get(1)
                    .filter(|token| token.kind == TokenKind::Variable)
                else {
                    continue;
                };
                let name = &source[variable.range.clone()];
                if !name.starts_with("{_") || name.contains('%') {
                    continue;
                }
                let Some(scope) = root_scope(&self.rows, row) else {
                    continue;
                };
                Some((SymbolKind::LocalVariable, variable.range.clone(), scope))
            } else {
                None
            };
            if let Some((kind, range, scope)) = declaration {
                push_symbol(
                    &mut self.symbols,
                    kind,
                    &source[range.clone()],
                    range,
                    scope,
                );
            }
        }
    }
}

fn root_scope(rows: &[Row], row: &Row) -> Option<Range<usize>> {
    let mut at = row.parent?;
    while let Some(parent) = rows[at].parent {
        at = parent;
    }
    let root = &rows[at];
    Some(root.line.code.start..root.end)
}

fn function_parameters(
    source: &str,
    tokens: &[Token],
    scope: Range<usize>,
    symbols: &mut Vec<Symbol>,
) {
    // Только голые параметры уровня списка. Внутренние запятые в
    // выражениях значения по умолчанию не начинают новый параметр.
    let mut depth = 1usize;
    let mut at_parameter = true;
    let mut pending = Vec::new();
    for pair in tokens[3..].windows(2) {
        let name = &source[pair[0].range.clone()];
        match name {
            "(" | "[" => depth += 1,
            ")" if depth == 1 => break,
            ")" | "]" => depth = depth.saturating_sub(1),
            "," if depth == 1 => at_parameter = true,
            _ if depth == 1 && at_parameter => {
                if identifier(name) && pair[1].kind == TokenKind::Colon {
                    pending.push((format!("{{_{name}}}"), pair[0].range.clone()));
                }
                at_parameter = false;
            }
            _ => {}
        }
    }
    if !tokens[3..]
        .iter()
        .any(|token| &source[token.range.clone()] == ")")
    {
        return;
    }
    for (name, range) in pending {
        push_symbol(
            symbols,
            SymbolKind::LocalVariable,
            &name,
            range,
            scope.clone(),
        );
    }
}

fn push_symbol(
    symbols: &mut Vec<Symbol>,
    kind: SymbolKind,
    name: &str,
    declaration: Range<usize>,
    scope: Range<usize>,
) {
    if name.is_empty()
        || name.len() > MAX_SYMBOL_BYTES
        || symbols.len() == MAX_SYMBOLS
        || name.chars().any(char::is_control)
    {
        return;
    }
    symbols.push(Symbol {
        kind,
        name: name.into(),
        declaration,
        scope,
    });
}

pub(crate) fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}

pub(crate) fn first_range(line: &Line) -> Range<usize> {
    line.first()
        .map_or_else(|| line.code.clone(), |token| token.range.clone())
}

/// Индекс слова function; local является частью заголовка только в поддерживающей версии.
pub(crate) fn function_head(source: &str, line: &Line, local: bool) -> Option<usize> {
    if line.head(source).eq_ignore_ascii_case("function") {
        return Some(0);
    }
    (local
        && line.head(source).eq_ignore_ascii_case("local")
        && line
            .tokens
            .get(1)
            .is_some_and(|t| source[t.range.clone()].eq_ignore_ascii_case("function")))
    .then_some(1)
}

fn block_kind(
    source: &str,
    line: &Line,
    parent: Option<usize>,
    rows: &[Row],
    local_functions: bool,
) -> Block {
    let head = line.head(source);
    if parent.is_none() {
        let count = line.tokens.len();
        if head.eq_ignore_ascii_case("on")
            || count == 2
                && ["join", "quit"]
                    .iter()
                    .any(|name| head.eq_ignore_ascii_case(name))
        {
            Block::Event
        } else if function_head(source, line, local_functions).is_some() {
            Block::Function
        } else if head.eq_ignore_ascii_case("command")
            && line
                .tokens
                .get(1)
                .is_some_and(|name| name.kind == TokenKind::Word)
        {
            // Объявление принимает незаключённое в кавычки имя с / или
            // без него. Само событие command: и фильтр в кавычках — не объявление.
            Block::Command
        } else if count == 2 && head.eq_ignore_ascii_case("options") {
            Block::Options
        } else if count == 2 && head.eq_ignore_ascii_case("variables") {
            Block::Variables
        } else if count == 2 && head.eq_ignore_ascii_case("aliases") {
            Block::Aliases
        } else {
            Block::Other
        }
    } else if head.eq_ignore_ascii_case("trigger")
        && parent.is_some_and(|parent| rows[parent].block == Some(Block::Command))
    {
        Block::Trigger
    } else if head.eq_ignore_ascii_case("if") {
        Block::If
    } else if head.eq_ignore_ascii_case("then")
        && (line.tokens.len() == 2
            || line.tokens.len() == 3
                && source[line.tokens[1].range.clone()].eq_ignore_ascii_case("run"))
    {
        Block::Then
    } else if head.eq_ignore_ascii_case("else") {
        if line
            .tokens
            .get(1)
            .is_some_and(|t| source[t.range.clone()].eq_ignore_ascii_case("if"))
        {
            Block::ElseIf
        } else {
            Block::Else
        }
    } else if head.eq_ignore_ascii_case("loop") || head.eq_ignore_ascii_case("while") {
        Block::Loop
    } else {
        Block::Other
    }
}

#[cfg(test)]
mod tests {
    use crate::{DiagnosticReason, SymbolKind};

    use super::Document;
    use crate::profile::LineDialect;

    #[test]
    fn sibling_roots_have_independent_indent_and_recover_after_error() {
        let source =
            "on join:\n\tif true:\n\t \tsend \"broken indent\"\n\t\tstop\non quit:\n  stop\n";
        let doc = Document::read(source, LineDialect::QuotedHash);
        assert_eq!(doc.diagnostics.len(), 1);
        assert_eq!(
            doc.diagnostics[0].reason,
            Some(DiagnosticReason::MixedIndentation)
        );
        assert_eq!(
            &source[doc.rows[4].line.code.start..doc.rows[4].end],
            "on quit:\n  stop"
        );
    }

    #[test]
    fn ambiguous_logical_line_is_not_an_indentation_error() {
        let source = "on join:\n  send \"first\" \\\n     and \"second\"\n  stop\non quit:\n  stop";
        let doc = Document::read(source, LineDialect::QuotedHash);
        assert!(doc.diagnostics.is_empty());
        assert!(doc.rows[2].continuation);
        assert!(doc.rows[5].structural);
    }

    #[test]
    fn local_declarations_are_scoped_and_dynamic_names_are_not_invented() {
        let source = "options:\n  title: hello\nfunction greet(who: player):\n  set {_message} to \"hello\"\n  set {_dynamic::%{_who}%} to 42\non join:\n  stop\n";
        let doc = Document::read(source, LineDialect::QuotedHash);
        assert!(doc.diagnostics.is_empty());
        assert_eq!(
            doc.symbols
                .iter()
                .map(|symbol| (symbol.kind, symbol.name.as_str()))
                .collect::<Vec<_>>(),
            [
                (SymbolKind::Option, "title"),
                (SymbolKind::LocalVariable, "{_who}"),
                (SymbolKind::Function, "greet"),
                (SymbolKind::LocalVariable, "{_message}"),
            ],
        );
        let at = source.find("on join:").unwrap();
        assert!(
            doc.symbols
                .iter()
                .filter(|s| s.kind == SymbolKind::LocalVariable)
                .all(|s| !s.scope.contains(&at))
        );
    }
}
