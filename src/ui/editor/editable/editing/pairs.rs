//! Умные пары принадлежат конкретному виджету и подтверждённому снимку текста.
//! Никакие имеющиеся в файле скобки не считаются автоматически созданными.
use crate::workspace::editor_commands::{Edit, Selection, lexical};
use crate::workspace::{PreviewText, SyntaxAnalysis, SyntaxFormat, TextSource, word_char};
use eframe::egui::{Context, Id, util::IdTypeMap};
use msstudio::{
    hocon::HoconHighlightKind as H, json::JsonHighlightKind as J, toml::TomlHighlightKind as T,
    yaml::YamlHighlightKind as Y,
};
use std::ops::Range;

const MAX_PENDING: usize = 64;

#[derive(Clone, Copy, Debug)]
pub(super) struct Generated {
    open: usize,
    close: usize,
    left: u8,
    right: u8,
}

#[derive(Clone, Default)]
pub(in crate::ui::editor::editable) struct Pairs {
    generated: Vec<Generated>,
}

#[derive(Clone)]
struct Stored {
    expected: TextSource,
    pairs: Pairs,
}

fn memory_id(id: Id) -> Id {
    id.with("generated-closers")
}

pub(in crate::ui::editor::editable) fn release(data: &mut IdTypeMap, id: Id) {
    data.remove::<Stored>(memory_id(id));
}

pub(in crate::ui::editor::editable) fn load(ctx: &Context, id: Id, source: &TextSource) -> Pairs {
    let stored = ctx.data_mut(|data| data.get_temp::<Stored>(memory_id(id)));
    stored
        .filter(|stored| {
            stored.expected.same_identity(source) || stored.expected.as_ref() == source.as_ref()
        })
        .map_or_else(Pairs::default, |stored| stored.pairs)
}

impl Pairs {
    pub fn is_empty(&self) -> bool {
        self.generated.is_empty()
    }

    pub fn clear(&mut self) {
        self.generated.clear();
    }

    pub fn persist(&self, ctx: &Context, id: Id, expected: TextSource) {
        ctx.data_mut(|data| {
            if self.is_empty() {
                release(data, id);
            } else {
                data.insert_temp(
                    memory_id(id),
                    Stored {
                        expected,
                        pairs: self.clone(),
                    },
                );
            }
        });
    }

    /// Отслеживание реальных байтовых замен, а не поиск похожих скобок в новом тексте.
    pub fn edited(&mut self, removed: Range<usize>, added: usize) {
        let map = |at: usize| {
            if removed.contains(&at) {
                None
            } else if at >= removed.end {
                Some(at - removed.len() + added)
            } else {
                Some(at)
            }
        };
        self.generated.retain_mut(|pair| {
            let (Some(open), Some(close)) = (map(pair.open), map(pair.close)) else {
                return false;
            };
            pair.open = open;
            pair.close = close;
            true
        });
    }

    pub(super) fn register(&mut self, generated: Generated) {
        if self.generated.len() == MAX_PENDING {
            self.generated.remove(0);
        }
        self.generated.push(generated);
    }

    // Вне текущего сеанса набора не превращаем старые скобки в скрытые операции.
    pub fn retain_selection(&mut self, source: &str, head: usize, anchor: usize) {
        self.generated.retain(|pair| {
            pair.exists(source)
                && (pair.open + 1..=pair.close).contains(&head)
                && (pair.open + 1..=pair.close).contains(&anchor)
        });
    }

    pub(super) fn type_text(
        &mut self,
        source: &str,
        selection: Selection,
        text: String,
        document: &PreviewText,
    ) -> Typed {
        let range = selection.range();
        let fallback = |text| Typed::edit(Edit::replace(range.clone(), text));
        let Some(format) = document.syntax_format() else {
            return fallback(text);
        };
        let Some(byte) = delimiter(&text, format) else {
            return fallback(text);
        };
        let at = range.start;
        if range.is_empty()
            && let Some(index) = self.generated.iter().position(|pair| {
                pair.close == at && pair.right == byte && pair.valid(source, format)
            })
        {
            self.generated.remove(index);
            return Typed::edit(Edit {
                range: at..at,
                text: String::new(),
                selection: Selection::caret(at + 1),
            });
        }
        let Some(right) = close_for(byte, format) else {
            return fallback(text);
        };
        let context = lexical::caret(source, at, format);
        let exact = if source == &*document.text {
            document.analysis()
        } else {
            None
        };
        if !context.code()
            || format == SyntaxFormat::Yaml && !context.node_start
            || authoritative_literal(exact, source, at)
            || byte == b'"' && escaped(source, at)
            || byte == b'{' && format == SyntaxFormat::Hocon && source[..at].ends_with('$')
        {
            return fallback(text);
        }
        let quote = byte == right;
        if quote
            && format != SyntaxFormat::Yaml
            && source[..at].chars().next_back().is_some_and(|ch| {
                !ch.is_whitespace() && !matches!(ch, '=' | ':' | '[' | '{' | ',' | '.')
            })
        {
            return fallback(text);
        }
        if range.is_empty() {
            if quote && source[at..].chars().next().is_some_and(word_char) {
                // Не строим новую строку перед началом уже существующего идентификатора.
                return fallback(text);
            }
            if source.as_bytes().get(at) == Some(&right)
                && (quote
                    || !self
                        .generated
                        .iter()
                        .any(|pair| pair.close == at && pair.right == right && pair.exists(source)))
            {
                // Уже имеющийся символ остаётся исходным; не присваиваем ему provenance.
                return fallback(text);
            }
            return Typed::pair(range, String::new(), byte, right, false, false);
        }
        let tail = lexical::caret(source, range.end, format);
        if !tail.code() || authoritative_literal(exact, source, range.end) {
            return fallback(text);
        }
        let selected = &source[range.clone()];
        let body = simple_body(selected, byte, right, format);
        if quote
            && (body.contains('\n')
                || body.contains(char::from(right))
                || byte == b'"' && body.contains('\\'))
        {
            // Сложную строку не заменяем и не экранируем без понятной семантики.
            return Typed::edit(Edit {
                range: at..at,
                text: String::new(),
                selection,
            });
        }
        Typed::pair(
            range,
            body.to_owned(),
            byte,
            right,
            true,
            selection.head < selection.anchor,
        )
    }

    pub(super) fn backspace(
        &self,
        source: &str,
        selection: Selection,
        format: Option<SyntaxFormat>,
    ) -> Option<Edit> {
        let range = selection.range();
        if !range.is_empty() {
            return Some(Edit::replace(range, String::new()));
        }
        let at = range.start;
        if let Some(format) = format
            && let Some(pair) = self
                .generated
                .iter()
                .find(|pair| pair.open + 1 == at && pair.close == at && pair.valid(source, format))
        {
            return Some(Edit::replace(pair.open..pair.close + 1, String::new()));
        }
        let before = source[..at].char_indices().next_back()?.0;
        Some(Edit::replace(before..at, String::new()))
    }
}

impl Generated {
    fn exists(self, source: &str) -> bool {
        self.open < self.close
            && source.as_bytes().get(self.open) == Some(&self.left)
            && source.as_bytes().get(self.close) == Some(&self.right)
    }

    fn valid(self, source: &str, format: SyntaxFormat) -> bool {
        if !self.exists(source) {
            return false;
        }
        let opening = lexical::caret(source, self.open, format);
        if !opening.code() || format == SyntaxFormat::Yaml && !opening.node_start {
            return false;
        }
        let context = lexical::caret(source, self.close, format);
        if self.left == self.right {
            context
                .quote
                .is_some_and(|q| q.byte == self.left && !q.triple)
                && !context.block
                && !context.comment
                && matching_quote(source, self, format)
        } else {
            context.code() && lexical::matching_braces(source, self.open, self.close, format)
        }
    }
}

pub(super) struct Typed {
    pub edit: Edit,
    pub generated: Option<Generated>,
}

impl Typed {
    fn edit(edit: Edit) -> Self {
        Self {
            edit,
            generated: None,
        }
    }

    fn pair(
        range: Range<usize>,
        body: String,
        left: u8,
        right: u8,
        selected: bool,
        reverse: bool,
    ) -> Self {
        let open = range.start;
        let close = open + 1 + body.len();
        let text = format!("{}{body}{}", char::from(left), char::from(right));
        let selection = if selected {
            if reverse {
                Selection {
                    head: open + 1,
                    anchor: close,
                }
            } else {
                Selection {
                    head: close,
                    anchor: open + 1,
                }
            }
        } else {
            Selection::caret(open + 1)
        };
        Self {
            edit: Edit {
                range,
                text,
                selection,
            },
            generated: Some(Generated {
                open,
                close,
                left,
                right,
            }),
        }
    }
}

pub(super) fn trigger(text: &str, format: Option<SyntaxFormat>) -> bool {
    format.and_then(|format| delimiter(text, format)).is_some()
}

fn delimiter(text: &str, format: SyntaxFormat) -> Option<u8> {
    let [byte] = text.as_bytes() else { return None };
    if format == SyntaxFormat::Properties {
        return None;
    }
    (close_for(*byte, format).is_some() || matches!(byte, b']' | b'}')).then_some(*byte)
}

fn close_for(left: u8, format: SyntaxFormat) -> Option<u8> {
    match (format, left) {
        (SyntaxFormat::Properties, _) => None,
        (_, b'[') => Some(b']'),
        (_, b'{') => Some(b'}'),
        (_, b'"') => Some(b'"'),
        (SyntaxFormat::Yaml | SyntaxFormat::Toml, b'\'') => Some(b'\''),
        _ => None,
    }
}

fn escaped(source: &str, at: usize) -> bool {
    source.as_bytes()[..at]
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'\\')
        .count()
        % 2
        == 1
}

fn matching_quote(source: &str, pair: Generated, format: SyntaxFormat) -> bool {
    let body = &source.as_bytes()[pair.open + 1..pair.close];
    let mut i = 0;
    while i < body.len() {
        let byte = body[i];
        if byte == b'\n' && format != SyntaxFormat::Yaml {
            return false;
        }
        if pair.left == b'"' && byte == b'\\' {
            i += 2;
            if i > body.len() {
                return false;
            }
            continue;
        }
        if byte == pair.left {
            if pair.left == b'\'' && format == SyntaxFormat::Yaml && body.get(i + 1) == Some(&byte)
            {
                i += 2;
                continue;
            }
            return false;
        }
        i += 1;
    }
    true
}

fn simple_body(selected: &str, left: u8, right: u8, format: SyntaxFormat) -> &str {
    let bytes = selected.as_bytes();
    if bytes.len() < 2 {
        return selected;
    }
    let old_left = bytes[0];
    let old_right = bytes[bytes.len() - 1];
    let inner = &bytes[1..bytes.len() - 1];
    let old_quote = old_left == old_right;
    let new_quote = left == right;
    if close_for(old_left, format) == Some(old_right)
        && old_quote == new_quote
        && (old_quote || old_left != left)
        && !inner.contains(&old_right)
    {
        &selected[1..selected.len() - 1]
    } else {
        selected
    }
}

// Актуальные спаны дополняют консервативную лексическую проверку. Проекции
// подсветки не доказывают структурный контекст.
fn authoritative_literal(analysis: Option<&SyntaxAnalysis>, source: &str, at: usize) -> bool {
    macro_rules! in_span {
        ($doc:expr, $comment:pat, $literal:pat, $plain:pat, $key:pat) => {{
            let spans = &$doc.highlights;
            let index = spans.partition_point(|span| span.range.end < at);
            spans[index..]
                .iter()
                .take_while(|span| span.range.start <= at)
                .any(|span| {
                    let inside = span.range.start < at && at < span.range.end;
                    let data = &source[span.range.clone()];
                    matches!(span.kind, $comment) && span.range.start < at && at <= span.range.end
                        || inside
                            && (matches!(span.kind, $literal)
                                || matches!(span.kind, $plain) && data.contains('\n')
                                || matches!(span.kind, $key) && data.starts_with(['"', '\'']))
                })
        }};
    }
    match analysis {
        Some(SyntaxAnalysis::Yaml(doc)) => in_span!(doc, Y::Comment, Y::Quoted, Y::Plain, Y::Key),
        Some(SyntaxAnalysis::Toml(doc)) => in_span!(
            doc,
            T::Comment,
            T::String | T::Escape | T::InvalidEscape,
            T::Comment,
            T::Key
        ),
        Some(SyntaxAnalysis::Json(doc)) => in_span!(
            doc,
            J::Comment,
            J::String | J::Escape | J::InvalidEscape,
            J::Comment,
            J::Key
        ),
        Some(SyntaxAnalysis::Hocon(doc)) => in_span!(
            doc,
            H::Comment,
            H::String | H::Escape | H::InvalidEscape,
            H::Comment,
            H::Key
        ),
        _ => false,
    }
}
