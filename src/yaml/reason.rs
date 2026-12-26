//! Типизированная причина ScanError из закреплённого Saphyr 0.4.1.
//! Библиотека не выдаёт enum ошибок: сопоставляем только известные точные
//! сообщения scanner.rs, parser.rs, input.rs. Сырые строки не сохраняем.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YamlDiagnosticReason {
    NullCharacter,
    UnprintableCharacter,
    ByteOrderMarkInsideDocument,
    UnexpectedEof,
    ExpectedToken,
    ExpectedDocumentStart,
    ExpectedDocumentEnd,
    ContentAfterDocumentEnd,
    ExpectedNodeContent,
    ExpectedMappingKey,
    ExpectedKeyColon,
    FlowMappingSeparator,
    FlowSequenceSeparator,
    ExpectedBlockDash,
    BlockSequenceEntryNotAllowed,
    BlockDashOutsideBlock,
    MappingKeyNotAllowed,
    MappingValueNotAllowed,
    InvalidColonPlacement,
    ExpectedWhitespace,
    WhitespaceAfterColon,
    WhitespaceAfterDash,
    InvalidIndentation,
    TabNotAllowed,
    MisplacedBracket,
    ReservedCharacter,
    UnterminatedQuotedScalar,
    QuotedDocumentIndicator,
    QuotedTrailingContent,
    UnknownEscape,
    ExpectedHexDigits,
    InvalidUnicodeEscape,
    InvalidBlockScalarIndicator,
    InvalidBlockScalarHeader,
    UnexpectedPlainScalarEnd,
    PlainDashBeforeDelimiter,
    CommentInsideMultiline,
    CommentNeedsWhitespace,
    DuplicateVersionDirective,
    DuplicateTagDirective,
    InvalidDirective,
    UndeclaredTagHandle,
    InvalidTag,
    InvalidTagEscape,
    InvalidAnchorAlias,
}

impl YamlDiagnosticReason {
    pub(super) fn from_scan_info(info: &str) -> Option<Self> {
        use YamlDiagnosticReason::*;
        Some(match info {
            "found unprintable character" => UnprintableCharacter,
            "a byte order mark must not appear inside a document" => ByteOrderMarkInsideDocument,
            "unexpected eof" => UnexpectedEof,
            "did not find expected next token" | "did not find expected <stream-start>" => {
                ExpectedToken
            }
            "did not find expected <document-start>" | "did not find expected <document start>" => {
                ExpectedDocumentStart
            }
            "missing explicit document end marker before directive" => ExpectedDocumentEnd,
            "invalid content after document end marker" => ContentAfterDocumentEnd,
            "while parsing a node, did not find expected node content" => ExpectedNodeContent,
            "simple key expected" | "while parsing a block mapping, did not find expected key" => {
                ExpectedMappingKey
            }
            "simple key expect ':'" => ExpectedKeyColon,
            "while parsing a flow mapping, did not find expected ',' or '}'" => {
                FlowMappingSeparator
            }
            "while parsing a flow sequence, expected ',' or ']'" => FlowSequenceSeparator,
            "while parsing a block collection, did not find expected '-' indicator" => {
                ExpectedBlockDash
            }
            "block sequence entries are not allowed in this context" => {
                BlockSequenceEntryNotAllowed
            }
            r#""-" is only valid inside a block"# => BlockDashOutsideBlock,
            "mapping keys are not allowed in this context" => MappingKeyNotAllowed,
            "mapping values are not allowed in this context" => MappingValueNotAllowed,
            "illegal placement of ':' indicator" => InvalidColonPlacement,
            "expected whitespace" => ExpectedWhitespace,
            "':' must be followed by a valid YAML whitespace"
            | "':' may not precede any of `[{` in flow mapping" => WhitespaceAfterColon,
            "'-' must be followed by a valid YAML whitespace" => WhitespaceAfterDash,
            "invalid indentation"
            | "invalid indentation for anchor"
            | "wrongly indented line in block scalar"
            | "invalid indentation in quoted scalar"
            | "invalid indentation in flow construct" => InvalidIndentation,
            "tabs disallowed within this context (block indentation)"
            | "a block scalar content cannot start with a tab"
            | "tab cannot be used as indentation"
            | "while scanning a plain scalar, found a tab"
            | "tabs disallowed in this context" => TabNotAllowed,
            "misplaced bracket" => MisplacedBracket,
            // Единственное динамическое сообщение scanner.rs. Формат
            // фиксирован и возникает только для этих трёх символов;
            // не принимаем произвольные строки с похожим префиксом.
            "unexpected character: `%'"
            | "unexpected character: `@'"
            | "unexpected character: ``'" => ReservedCharacter,
            "while scanning a quoted scalar, found unexpected end of stream" => {
                UnterminatedQuotedScalar
            }
            "while scanning a quoted scalar, found unexpected document indicator" => {
                QuotedDocumentIndicator
            }
            "invalid trailing content after double-quoted scalar" => QuotedTrailingContent,
            "while parsing a quoted scalar, found unknown escape character" => UnknownEscape,
            "while parsing a quoted scalar, did not find expected hexadecimal number" => {
                ExpectedHexDigits
            }
            "while parsing a quoted scalar, found invalid Unicode character escape code" => {
                InvalidUnicodeEscape
            }
            "while scanning a block scalar, found an indentation indicator equal to 0" => {
                InvalidBlockScalarIndicator
            }
            "while scanning a block scalar, did not find expected comment or line break" => {
                InvalidBlockScalarHeader
            }
            "unexpected end of plain scalar" => UnexpectedPlainScalarEnd,
            "plain scalar cannot start with '-' followed by ,[]{}" => PlainDashBeforeDelimiter,
            "comment intercepting the multiline text" => CommentInsideMultiline,
            "comments must be separated from other tokens by whitespace" => CommentNeedsWhitespace,
            "duplicate version directive" => DuplicateVersionDirective,
            "the TAG directive must only be given at most once per handle in the same document" => {
                DuplicateTagDirective
            }
            "while scanning a directive, did not find expected comment or line break"
            | "while scanning a YAML directive, did not find expected digit or '.' character"
            | "while scanning a directive, could not find expected directive name"
            | "while scanning a directive, found unexpected non-alphabetical character"
            | "while scanning a YAML directive, found extremely long version number"
            | "while scanning a YAML directive, did not find expected version number"
            | "while scanning TAG, did not find expected whitespace or line break" => {
                InvalidDirective
            }
            "the handle wasn't declared" => UndeclaredTagHandle,
            "while scanning a tag, did not find expected whitespace or line break"
            | "while scanning a tag, did not find expected '!'"
            | "while parsing a tag directive, did not find expected '!'"
            | "invalid global tag character"
            | "while scanning a verbatim tag, did not find the expected '>'"
            | "while parsing a tag, did not find expected tag URI" => InvalidTag,
            "while parsing a tag, found an invalid escape sequence"
            | "while parsing a tag, found an incorrect leading UTF-8 byte"
            | "while parsing a tag, found an incorrect trailing UTF-8 byte"
            | "while parsing a tag, found an invalid UTF-8 codepoint" => InvalidTagEscape,
            "while scanning an anchor or alias, did not find expected alphabetic or numeric character" => {
                InvalidAnchorAlias
            }
            // Не подменяем неизвестную причину предположением. Уже
            // типизированные DuplicateKey/UnknownAlias/ResourceLimit
            // по-прежнему описываются существующим kind.
            _ => return None,
        })
    }
}
