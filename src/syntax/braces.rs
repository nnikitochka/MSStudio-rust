//! Индекс только реальных токенов скобок заполненного снимка. Не ищем
//! символы в произвольном тексте и не запускаем парсер на движении каретки.
const UNMATCHED: u32 = u32::MAX;
const MAX_DELIMITERS: usize = 16_384;

#[derive(Debug, Default)]
pub(crate) struct BraceIndex {
    tokens: Vec<Brace>,
}

#[derive(Debug)]
struct Brace {
    byte: u32,
    mate: u32,
    symbol: u8,
}

fn opening(symbol: u8) -> bool {
    matches!(symbol, b'[' | b'{' | b'(')
}

fn counterpart(symbol: u8) -> Option<u8> {
    match symbol {
        b']' => Some(b'['),
        b'}' => Some(b'{'),
        b')' => Some(b'('),
        _ => None,
    }
}

impl BraceIndex {
    pub(crate) fn build(tokens: impl Iterator<Item = (usize, u8)>) -> Self {
        let mut index = Self::default();
        let mut stack: Vec<usize> = Vec::new();
        for (byte, symbol) in tokens {
            if !opening(symbol) && counterpart(symbol).is_none() {
                continue;
            }
            if index.tokens.len() == MAX_DELIMITERS
                || byte >= UNMATCHED as usize
                || index
                    .tokens
                    .last()
                    .is_some_and(|last| last.byte as usize >= byte)
            {
                return Self::default();
            }
            let current = index.tokens.len();
            index.tokens.push(Brace {
                byte: byte as u32,
                mate: UNMATCHED,
                symbol,
            });
            if opening(symbol) {
                stack.push(current);
            } else if let Some(previous) = stack.pop()
                && Some(index.tokens[previous].symbol) == counterpart(symbol)
            {
                index.tokens[current].mate = index.tokens[previous].byte;
                index.tokens[previous].mate = byte as u32;
            } else {
                // На неверном вложении не связываем через несовместимый тип.
                stack.clear();
            }
        }
        index
    }

    /// Только при уже доказанной нейтральности правки. Проверяем, что
    /// никакой исходный токен пары не изменён, и сдвигаем оба адреса.
    pub(super) fn project(&self, change: &super::projection::Change) -> Option<Self> {
        let map = |byte: u32| -> Option<u32> {
            if byte == UNMATCHED {
                return Some(UNMATCHED);
            }
            let byte = byte as usize;
            u32::try_from(change.unchanged(byte..byte + 1)?.start).ok()
        };
        let tokens = self
            .tokens
            .iter()
            .map(|token| {
                Some(Brace {
                    byte: map(token.byte)?,
                    mate: map(token.mate)?,
                    symbol: token.symbol,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { tokens })
    }

    fn token(&self, byte: usize) -> Option<&Brace> {
        let byte = u32::try_from(byte).ok()?;
        self.tokens
            .binary_search_by_key(&byte, |token| token.byte)
            .ok()
            .map(|i| &self.tokens[i])
    }

    pub(super) fn adjacent(&self, caret: usize) -> Option<(usize, Option<usize>)> {
        let before = caret.checked_sub(1).and_then(|byte| self.token(byte));
        let at = self.token(caret);
        // IDEA: после закрывающей, перед открывающей, после открывающей,
        // перед закрывающей. Сначала ищем подходящую существующую пару.
        let candidates = [
            before.filter(|t| !opening(t.symbol)),
            at.filter(|t| opening(t.symbol)),
            before.filter(|t| opening(t.symbol)),
            at.filter(|t| !opening(t.symbol)),
        ];
        let token = candidates
            .iter()
            .flatten()
            .copied()
            .find(|t| t.mate != UNMATCHED)
            .or_else(|| candidates.into_iter().flatten().next())?;
        Some((
            token.byte as usize,
            (token.mate != UNMATCHED).then_some(token.mate as usize),
        ))
    }

    pub(super) fn bytes(&self) -> usize {
        self.tokens.capacity() * size_of::<Brace>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mismatch_never_pairs_across_intervening_incompatible_delimiter() {
        let index = BraceIndex::build("[{]}[]".bytes().enumerate());
        assert_eq!(index.adjacent(0), Some((0, None)));
        assert_eq!(index.adjacent(2), Some((1, None)));
        assert_eq!(index.adjacent(4), Some((4, Some(5))));
        assert_eq!(index.adjacent(6), Some((5, Some(4))));
    }
    #[test]
    fn nested_and_ambiguous_adjacent_tokens_prefer_existing_pairs() {
        let index = BraceIndex::build("[{}][]".bytes().enumerate());
        assert_eq!(index.adjacent(1), Some((1, Some(2))));
        assert_eq!(index.adjacent(4), Some((3, Some(0))));
        assert_eq!(index.adjacent(5), Some((4, Some(5))));
        assert!(
            BraceIndex::build(std::iter::repeat_n(b'[', MAX_DELIMITERS + 1).enumerate())
                .adjacent(1)
                .is_none()
        );
    }
}

#[cfg(test)]
mod parser_tests {
    #[test]
    fn yaml_flow_braces_are_not_plain_or_quoted_scalar_text() {
        let source = "key: [{name: \"literal[}\"}]\nscalar: |\n  [fake]\n";
        let a = crate::yaml::analyze(source);
        let open = source.find('[').unwrap();
        let close = source.find("}]").unwrap() + 1;
        assert_eq!(a.adjacent_brace(open), Some((open, Some(close))));
        assert_eq!(a.adjacent_brace(source.find("literal[").unwrap() + 7), None);
        assert_eq!(a.adjacent_brace(source.find("[fake]").unwrap() + 1), None);
        let plain = "plain: abc[}] text";
        assert_eq!(
            crate::yaml::analyze(plain).adjacent_brace(plain.find('[').unwrap()),
            None
        );
        let malformed = r#"key: "unterminated [{]"#;
        assert_eq!(
            crate::yaml::analyze(malformed).adjacent_brace(malformed.find('[').unwrap()),
            None
        );
    }

    #[test]
    fn toml_headers_and_nested_arrays_are_real_pairs_and_strings_are_not() {
        let source = "[[table]]\nvalues=[[1], [2]]\nquote=\"\"\"\n[not a header]\n\"\"\"";
        let a = crate::toml::analyze(source);
        assert_eq!(a.adjacent_brace(0), Some((0, Some(8))));
        assert_eq!(a.adjacent_brace(1), Some((1, Some(7))));
        let array = source.find("=[[").unwrap() + 1;
        let close = source.find("[2]]").unwrap() + 3;
        assert_eq!(a.adjacent_brace(array), Some((array, Some(close))));
        assert_eq!(
            a.adjacent_brace(source.find("[not a header]").unwrap()),
            None
        );
        let malformed = r#"value = "unterminated [}"#;
        assert_eq!(
            crate::toml::analyze(malformed).adjacent_brace(malformed.find('[').unwrap()),
            None
        );
    }

    #[test]
    fn json_lexical_delimiters_survive_invalid_nesting_without_matching_literals() {
        let source = r#"{"literal":"[\"}]","rows":[1,{"n":2}]}"#;
        let a = crate::json::analyze(source);
        let literal = source.find("[\\").unwrap();
        assert_eq!(a.adjacent_brace(literal + 1), None);
        let open = source.find("[1").unwrap();
        let close = source.rfind("}]").unwrap() + 1;
        assert_eq!(a.adjacent_brace(open), Some((open, Some(close))));
        let malformed = r#"{"rows":[}"#;
        let a = crate::json::analyze(malformed);
        let open = malformed.find('[').unwrap();
        assert_eq!(a.adjacent_brace(open), Some((open, None)));
        let comment = "{ // [ comment ]\n  \"x\": [1] }";
        let a = crate::json::analyze(comment);
        assert_eq!(
            a.adjacent_brace(comment.find("[ comment").unwrap() + 1),
            None
        );
    }

    #[test]
    fn hocon_substitutions_keep_lexical_boundaries_and_literal_parentheses_stay_text() {
        let source = "value = ${foo.\"literal[}\"}\nnormal = text(word)\ninclude file(\"x\")";
        let a = crate::hocon::analyze(source);
        let open = source.find("${").unwrap() + 1;
        let close = source.find("}\"}").unwrap() + 2;
        assert_eq!(a.adjacent_brace(open), Some((open, Some(close))));
        assert_eq!(a.adjacent_brace(source.find("literal[").unwrap() + 7), None);
        assert_eq!(a.adjacent_brace(source.find("(word)").unwrap()), None);
        let paren = source.find("file(").unwrap() + 4;
        assert_eq!(
            a.adjacent_brace(paren),
            Some((paren, Some(source.len() - 1)))
        );
    }
}
