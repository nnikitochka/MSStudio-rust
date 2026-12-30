use std::{cmp::Reverse, collections::HashMap, ops::Range};

use crate::{
    DefinitionKind, Diagnostic, DiagnosticKind, DiagnosticReason as R, HighlightKind, HoverInfo,
    MAX_DIAGNOSTICS, MAX_HIGHLIGHTS, Profile, SkriptAnalysis, Symbol, SymbolKind,
    document::{Block, Document, Row, first_range},
    lexer::{Token, TokenKind, lex_line, push_highlight},
    pattern::{MatchBudget, Signature},
};

const MAX_FOLDS: usize = 4096;
const MAX_HOVERS: usize = 512;
// Запас для JSON-экранирования, записей подсветки и остальных результатов.
const MAX_HOVER_BYTES: usize = 96 * 1024;
const MAX_HOVER_DOCUMENT_BYTES: usize = 4096;

pub fn analyze(source: &str, profile: &Profile) -> SkriptAnalysis {
    let doc = Document::read(source, profile.line_dialect());
    let mut budget = MatchBudget::default();
    let symbols = SymbolIndex::new(&doc.symbols);
    let mut analysis = SkriptAnalysis {
        diagnostics: doc.diagnostics.clone(),
        catalog_is_partial: true,
        resource_limited: doc.limited,
        ..SkriptAnalysis::default()
    };
    let unreliable: Vec<_> = doc
        .rows
        .iter()
        .filter(|row| !row.structural)
        .map(|row| row.line.code.start)
        .collect();
    for row in &doc.rows {
        let line = &row.line;
        if analysis.highlights.len() == MAX_HIGHLIGHTS {
            analysis.resource_limited = true;
            break;
        }
        let recognized = if row.structural
            && !line.code.is_empty()
            && !doc.parent_kind(row).is_some_and(Block::data)
        {
            let code_end = if line.section() {
                line.tokens
                    .last()
                    .map_or(line.code.end, |token| token.range.start)
            } else {
                line.code.end
            };
            let code = source[line.code.start..code_end].trim_end();
            let endpoints = expression_endpoints(source, &line.tokens, line.code.start..code_end);
            profile.patterns().recognize(
                code,
                &endpoints,
                |kind| statement_kind(kind, row, &doc),
                &mut budget,
            )
        } else {
            None
        };
        let head_range = recognized.as_ref().map(|matched| {
            line.code.start + matched.head.start..line.code.start + matched.head.end
        });
        let lexical_kind = recognized
            .as_ref()
            .map_or(HighlightKind::Keyword, |matched| {
                highlight_kind(matched.signature.kind)
            });
        let mut arguments = Vec::new();
        if let Some(matched) = &recognized {
            for argument in matched.arguments.ranges() {
                let offset = line.code.start;
                let range = offset + argument.start..offset + argument.end;
                let condition = matches!(row.block, Some(Block::If | Block::ElseIf | Block::Loop));
                if let Some(found) = recognize_expression(
                    source,
                    range,
                    &line.tokens,
                    profile,
                    condition,
                    &mut budget,
                ) {
                    arguments.push(found);
                }
            }
        }
        let mut nested = Vec::new();
        for token in &line.tokens {
            for range in &token.interpolations {
                if let Some(inner) = lex_line(source, range.clone(), profile.line_dialect())
                    && !inner.has_issue()
                    && let Some(found) = recognize_expression(
                        source,
                        inner.code,
                        &inner.tokens,
                        profile,
                        false,
                        &mut budget,
                    )
                {
                    nested.push(found);
                }
            }
        }
        lint_line(&mut analysis.diagnostics, source, row, &doc);
        let scope_start = doc.scope_start(row);
        let mut tokens = line.tokens.iter().peekable();
        while let Some(token) = tokens.next() {
            let value = &source[token.range.clone()];
            let suffix = tokens.peek().map(|next| &source[next.range.clone()]);
            let local = symbols.get(token, value, suffix, scope_start);
            if let Some(symbol) = local {
                push_hover(
                    &mut analysis,
                    HoverInfo {
                        range: token.range.clone(),
                        title: symbol.name.clone(),
                        detail: symbol_detail(symbol.kind).into(),
                        documentation: String::new(),
                    },
                );
            }
            if token.kind == TokenKind::Word {
                let keyword = head_range.as_ref().is_some_and(|head| {
                    head.start <= token.range.start && head.end >= token.range.end
                });
                let structural_keyword = token.range.start == line.code.start
                    && row
                        .block
                        .is_some_and(|block| !matches!(block, Block::Other));
                let argument_kind = arguments
                    .iter()
                    .find(|(range, _)| {
                        range.start <= token.range.start && token.range.end <= range.end
                    })
                    .map(|(_, signature)| highlight_kind(signature.kind));
                let kind = if local.is_some_and(|s| s.kind == SymbolKind::Function) {
                    Some(HighlightKind::Function)
                } else if keyword || structural_keyword {
                    Some(lexical_kind)
                } else {
                    argument_kind
                };
                if let Some(kind) = kind {
                    push_highlight(&mut analysis.highlights, token.range.clone(), kind);
                }
            } else {
                token.highlight(&mut analysis.highlights);
            }
            if analysis.selections.len() < MAX_HIGHLIGHTS {
                analysis.selections.push(token.range.clone());
            }
        }
        if let Some(comment) = line.comment.clone() {
            push_highlight(&mut analysis.highlights, comment, HighlightKind::Comment);
        }
        if let Some((matched, range)) = recognized.zip(head_range) {
            signature_hover(&mut analysis, range, matched.signature);
        }
        for (range, signature) in arguments.into_iter().chain(nested) {
            signature_hover(&mut analysis, range, signature);
        }
        if row.block.is_some() && row.structural && row.end > line.range.end {
            let next_error = unreliable.partition_point(|&at| at < line.code.start);
            if unreliable.get(next_error).is_none_or(|&at| at >= row.end) {
                if analysis.folds.len() == MAX_FOLDS {
                    analysis.resource_limited = true;
                } else {
                    // Сворачивается тело, а не заголовок; начало у LF/CRLF
                    // сохраняет номер строки и весь текст заголовка.
                    analysis.folds.push(line.range.end..row.end);
                }
            }
        }
    }

    analysis
        .diagnostics
        .sort_unstable_by_key(|d| (d.range.start, d.range.end));
    analysis.diagnostics.dedup();
    analysis
        .folds
        .sort_unstable_by_key(|range| (range.start, Reverse(range.end)));
    analysis
        .hovers
        .sort_by_key(|h| (h.range.start, h.range.end));
    let mut prev_end = 0;
    analysis.hovers.retain(|entry| {
        if entry.range.start < prev_end {
            false
        } else {
            prev_end = entry.range.end;
            true
        }
    });
    analysis.resource_limited |= budget.exhausted() || profile.patterns().limited();
    analysis.symbols = doc.symbols;
    analysis
}

fn lint_line(diagnostics: &mut Vec<Diagnostic>, source: &str, row: &Row, doc: &Document) {
    let line = &row.line;
    let head = line.head(source);
    if head.is_empty() || row.continuation {
        return;
    }
    let parent = doc.parent_kind(row);
    let plain_code = doc.is_confirmed_code(row.parent) && !parent.is_some_and(Block::data);
    let is_core_effect = [
        "set",
        "send",
        "broadcast",
        "return",
        "add",
        "remove",
        "give",
    ]
    .iter()
    .any(|keyword| head.eq_ignore_ascii_case(keyword));
    let is_core_section = ["if", "else", "loop", "while"]
        .iter()
        .any(|keyword| head.eq_ignore_ascii_case(keyword));
    let is_core_structure = row.parent.is_none()
        && ["on", "command", "function"]
            .iter()
            .any(|keyword| head.eq_ignore_ascii_case(keyword));

    // В options, пользовательских секциях и неизвестных расширениях
    // текст может быть данными. Не переносим туда правила выражений.
    if plain_code && (is_core_effect || is_core_section) {
        for token in &line.tokens {
            if let Some((reason, range)) = token.issue.clone() {
                // У старых сборок # начинает комментарий даже внутри
                // кавычек, но при неизвестном диалекте не подтверждаем
                // ошибку этого случая только лексером.
                if line.comment.is_some() && token.kind == TokenKind::Quoted {
                    continue;
                }
                report(diagnostics, range, reason);
                return;
            }
        }
    }

    if line.has_issue() || line.code.is_empty() {
        return;
    }
    let code = &source[line.code.clone()];
    if code.ends_with('\\') || code.contains("{@") {
        // Продолжение строки и подстановка могут изменить грамматику.
        return;
    }
    let last = line.tokens.last();
    if !line.section()
        && line.tokens.len() > 1
        && is_core_structure
        && (head.eq_ignore_ascii_case("on")
            || head.eq_ignore_ascii_case("command")
            || last.is_some_and(|t| &source[t.range.clone()] == ")"))
    {
        report(
            diagnostics,
            line.code.end..line.code.end,
            R::MissingSectionColon,
        );
    }
    if plain_code {
        if line.section()
            && (head.eq_ignore_ascii_case("while") || head.eq_ignore_ascii_case("loop"))
            && line.tokens.len() == 2
        {
            report(diagnostics, first_range(line), R::MissingExpression);
        } else if head.eq_ignore_ascii_case("set")
            && line.tokens.len() == 3
            && line.tokens[1].kind == TokenKind::Variable
            && last.is_some_and(|t| source[t.range.clone()].eq_ignore_ascii_case("to"))
        {
            report(
                diagnostics,
                line.code.end..line.code.end,
                R::MissingExpression,
            );
        }
    }
}

fn report(diagnostics: &mut Vec<Diagnostic>, range: Range<usize>, reason: R) {
    if diagnostics.len() < MAX_DIAGNOSTICS {
        diagnostics.push(Diagnostic {
            range,
            kind: DiagnosticKind::Syntax,
            reason: Some(reason),
        });
    }
}

fn push_hover(analysis: &mut SkriptAnalysis, mut hover: HoverInfo) {
    if hover.range.is_empty() {
        return;
    }
    if hover.documentation.len() > MAX_HOVER_DOCUMENT_BYTES {
        let end = hover
            .documentation
            .floor_char_boundary(MAX_HOVER_DOCUMENT_BYTES);
        hover.documentation.truncate(end);
        analysis.resource_limited = true;
    }
    let bytes = hover.title.len() + hover.detail.len() + hover.documentation.len();
    if analysis.hovers.len() == MAX_HOVERS || analysis.hover_bytes + bytes > MAX_HOVER_BYTES {
        analysis.resource_limited = true;
        return;
    }
    analysis.hover_bytes += bytes;
    analysis.hovers.push(hover);
}

pub(crate) fn symbol_detail(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "Функция текущего скрипта",
        SymbolKind::Command => "Команда текущего скрипта",
        SymbolKind::Option => "Параметр текущего скрипта",
        SymbolKind::LocalVariable => "Локальная переменная",
    }
}

struct SymbolIndex<'a>(HashMap<(SymbolKind, &'a str, usize), Vec<&'a Symbol>>);

impl<'a> SymbolIndex<'a> {
    fn new(symbols: &'a [Symbol]) -> Self {
        let mut lookup = HashMap::<_, Vec<_>>::new();
        for symbol in symbols {
            lookup
                .entry((symbol.kind, symbol.name.as_str(), symbol.scope.start))
                .or_default()
                .push(symbol);
        }
        Self(lookup)
    }

    fn get(
        &self,
        token: &Token,
        value: &str,
        suffix: Option<&str>,
        scope_start: Option<usize>,
    ) -> Option<&'a Symbol> {
        let (kind, name) = match token.kind {
            TokenKind::Option => (
                SymbolKind::Option,
                value.strip_prefix("{@")?.strip_suffix('}')?,
            ),
            TokenKind::Variable if value.starts_with("{_") && !value.contains('%') => {
                (SymbolKind::LocalVariable, value)
            }
            TokenKind::Word if suffix == Some("(") => (SymbolKind::Function, value),
            _ => return None,
        };
        let start = if kind == SymbolKind::LocalVariable {
            scope_start?
        } else {
            0
        };
        let matches = self.0.get(&(kind, name, start))?;
        if kind == SymbolKind::LocalVariable {
            let end = matches.partition_point(|entry| entry.declaration.start <= token.range.start);
            matches.get(end.checked_sub(1)?).copied()
        } else {
            let [symbol] = matches.as_slice() else {
                return None;
            };
            Some(*symbol)
        }
    }
}

fn recognize_expression<'a>(
    source: &str,
    range: Range<usize>,
    tokens: &[Token],
    profile: &'a Profile,
    condition: bool,
    budget: &mut MatchBudget,
) -> Option<(Range<usize>, &'a Signature)> {
    let snippet = source.get(range.clone())?;
    let text = snippet.trim();
    if text.is_empty() {
        return None;
    }
    let start = range.start + snippet.len() - snippet.trim_start().len();
    let end = start + text.len();
    let endpoints = expression_endpoints(source, tokens, start..end);
    let matched = profile.patterns().recognize(
        text,
        &endpoints,
        |kind| {
            matches!(kind, DefinitionKind::Expression | DefinitionKind::Function)
                || condition && kind == DefinitionKind::Condition
        },
        budget,
    )?;
    Some((
        start + matched.head.start..start + matched.head.end,
        matched.signature,
    ))
}

fn expression_endpoints(source: &str, tokens: &[Token], window: Range<usize>) -> Vec<usize> {
    let mut endpoints = Vec::new();
    for token in tokens
        .iter()
        .filter(|t| t.range.start >= window.start && t.range.end <= window.end)
    {
        if token.kind == TokenKind::Word {
            let text = &source[token.range.clone()];
            // Граница получателя в "player's name": апостроф не
            // выделяется лексером в отдельный токен обычного текста.
            for (relative, _) in text.match_indices('\'') {
                if relative > 0 {
                    endpoints.push(token.range.start + relative - window.start);
                }
            }
        }
        endpoints.push(token.range.end - window.start);
    }
    endpoints
}

fn highlight_kind(kind: DefinitionKind) -> HighlightKind {
    match kind {
        DefinitionKind::Event => HighlightKind::Event,
        DefinitionKind::Function => HighlightKind::Function,
        DefinitionKind::Type => HighlightKind::Type,
        _ => HighlightKind::Keyword,
    }
}

fn signature_hover(analysis: &mut SkriptAnalysis, range: Range<usize>, signature: &Signature) {
    let availability = signature.source_description();
    let mut documentation = String::new();
    if !signature.documentation.is_empty() {
        append_plain_description(&mut documentation, &signature.documentation);
        documentation.push_str("\n\n");
    }
    documentation.push_str(&signature.pattern);
    if let Some(metadata) = &signature.metadata {
        if let Some(value) = &metadata.returns {
            documentation.push_str("\n\nТип результата: ");
            documentation.push_str(value);
        }
        if !metadata.since.is_empty() {
            documentation.push_str("\nВерсия появления: ");
            documentation.push_str(&metadata.since);
        }
        if !metadata.requirements.is_empty() {
            documentation.push_str("\nТребования: ");
            for (index, item) in metadata.requirements.iter().enumerate() {
                if index != 0 {
                    documentation.push_str(", ");
                }
                documentation.push_str(item);
            }
        }
        for example in &metadata.examples {
            documentation.push_str("\n\n");
            documentation.push_str(example);
        }
        documentation.push_str("\n\nИсточник: ");
        documentation.push_str(&metadata.reference);
    }
    push_hover(
        analysis,
        HoverInfo {
            range,
            title: signature.title.to_string(),
            detail: format!("{} · {availability}", signature.origin),
            documentation,
        },
    );
}

fn statement_kind(kind: DefinitionKind, row: &Row, doc: &Document) -> bool {
    if row.parent.is_none() {
        match row.block {
            Some(Block::Event) => kind == DefinitionKind::Event,
            Some(
                Block::Command
                | Block::Function
                | Block::Options
                | Block::Variables
                | Block::Aliases,
            ) => kind == DefinitionKind::Structure,
            _ => matches!(kind, DefinitionKind::Event | DefinitionKind::Structure),
        }
    } else if doc.parent_kind(row) == Some(Block::Command) || row.line.section() {
        kind == DefinitionKind::Section
    } else {
        matches!(kind, DefinitionKind::Effect | DefinitionKind::Condition)
    }
}

/// Справка показывается как обычный текст, не HTML. Убираем только
/// обёртку законченной документированной ссылки, сохраняя её название.
/// Шаблоны и примеры не проходят этот преобразователь.
fn append_plain_description(output: &mut String, mut text: &str) {
    while let Some(open) = text.find("<a ") {
        let candidate = &text[open..];
        let mut quote = None;
        let mut tag_end = None;
        for (index, ch) in candidate.char_indices() {
            if let Some(active) = quote {
                if active == ch {
                    quote = None;
                }
            } else if matches!(ch, '\'' | '"') {
                quote = Some(ch);
            } else if ch == '>' {
                tag_end = Some(index + 1);
                break;
            }
        }
        let Some(end) = tag_end else {
            output.push_str(text);
            return;
        };
        let tag = &candidate[..end];
        let label = &candidate[end..];
        if tag
            .split_ascii_whitespace()
            .any(|part| part.starts_with("href="))
            && let Some(close) = label.find("</a>")
        {
            output.push_str(&text[..open]);
            output.push_str(&label[..close]);
            text = &label[close + "</a>".len()..];
        } else {
            output.push_str(&text[..open + end]);
            text = label;
        }
    }
    output.push_str(text);
}

#[cfg(test)]
mod tests {
    use crate::{DiagnosticReason, HighlightKind, Profile};

    use super::analyze;

    #[test]
    fn command_declaration_does_not_get_event_documentation() {
        use crate::{CatalogBuilder, CatalogSource};
        let source = CatalogSource::new("Example", "3").unwrap();
        let mut builder = CatalogBuilder::default();
        builder
            .add_documentation_json(
                &source,
                "fixture",
                br#"{
            "version":{"major":2},
            "source":{"name":"Example","version":"3"},
            "events":[{"name":"Command event","patterns":["command [%strings%]"]}]
        }"#,
            )
            .unwrap();
        let profile = Profile::default().with_catalog(builder.finish());
        let text = concat!(
            "command /sample:\n  trigger:\n    stop\n",
            "command sample:\n  trigger:\n    stop\n",
            "on command:\n  stop\n",
            "command:\n  stop\n",
            "command \"sample\":\n  stop"
        );
        let report = analyze(text, &profile);
        for declared in ["command /sample", "command sample"] {
            let at = text.find(declared).unwrap();
            assert_eq!(report.hover_at(at).unwrap().title, "Команда");
        }
        for event in ["on command:", "\ncommand:", "command \"sample\""] {
            let at = text.find(event).unwrap() + usize::from(event.starts_with('\n'));
            assert_eq!(report.hover_at(at).unwrap().title, "Command event");
        }
    }

    #[test]
    fn plain_description_preserves_link_text_and_literal_angle_brackets() {
        let mut text = String::new();
        super::append_plain_description(
            &mut text,
            "See <a href=\"https://example.invalid?a=>\">the description</a> for <player>.",
        );
        assert_eq!(text, "See the description for <player>.");
        let mut literal = String::new();
        super::append_plain_description(&mut literal, "Unpaired <a href=\"test\">...");
        assert_eq!(literal, "Unpaired <a href=\"test\">...");
    }

    #[test]
    fn unknown_addon_is_not_an_error_and_known_folding_survives() {
        let text =
            "on join:\n  fancy third-party syntax arg\n  send \"✅\"\non quit:\n  set {_x} to\n";
        let result = analyze(text, &Profile::default());
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(
            result.diagnostics[0].reason,
            Some(DiagnosticReason::MissingExpression)
        );
        assert_eq!(result.folds.len(), 2);
        assert_eq!(result.hover_at(3).unwrap().title, "Вход игрока");
        assert!(result.highlights.iter().any(|span| {
            span.kind == HighlightKind::String && &text[span.range.clone()] == "\"✅\""
        }));
        assert!(result.catalog_is_partial);
    }

    #[test]
    fn exact_addon_expression_has_hover_inside_effect_and_string() {
        use crate::{CatalogBuilder, CatalogSource, DefinitionKind};
        let mut builder = CatalogBuilder::default();
        let origin = CatalogSource::new("Example", "3.2").unwrap();
        assert!(builder.add_declaration(
            &origin,
            DefinitionKind::Expression,
            "placeholder %string% from %player%",
            "Placeholder",
            "Synthetic"
        ));
        let profile = Profile::default().with_catalog(builder.finish());
        let source = "on join:\n  set {_x} to placeholder \"name\" from player\n  send \"next %placeholder \"\"name\"\" from player%\"";
        let report = analyze(source, &profile);
        let first = source.find("placeholder").unwrap();
        let last = source.rfind("placeholder").unwrap();
        assert!(
            report
                .hover_at(first)
                .unwrap()
                .detail
                .contains("Example 3.2")
        );
        assert!(
            report
                .hover_at(last)
                .unwrap()
                .detail
                .contains("Example 3.2")
        );
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn exact_documentation_wins_over_portable_label_without_hiding_ambiguity() {
        use crate::{CatalogBuilder, CatalogSource, DefinitionKind};
        let primary = CatalogSource::new("Skript", "2.13.2").unwrap();
        let other_a = CatalogSource::new("ExampleA", "1.0").unwrap();
        let other_b = CatalogSource::new("ExampleB", "1.0").unwrap();
        let raw = br#"{
            "version":{"major":2,"minor":0},
            "source":{"name":"Skript","version":"2.13.2"},
            "events":[{"name":"Exact Join","patterns":["join"],"description":"Tagged fixture"}]
        }"#;
        let mut builder = CatalogBuilder::default();
        builder
            .add_documentation_json(&primary, "fixture", raw)
            .unwrap();
        for addon in [&other_a, &other_b] {
            builder.add_declaration(
                addon,
                DefinitionKind::Effect,
                "paint garden",
                "Paint",
                "Synthetic",
            );
        }
        let profile = Profile::default().with_catalog(builder.finish());
        let source = "on join:\n  paint garden";
        let result = analyze(source, &profile);
        assert_eq!(result.hover_at(3).unwrap().title, "Exact Join");
        assert!(result.hover_at(source.find("paint").unwrap()).is_none());
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn large_event_catalog_does_not_halt_simple_event_lookup() {
        use crate::{CatalogBuilder, CatalogSource, DefinitionKind};
        let mut builder = CatalogBuilder::default();
        let addon = CatalogSource::new("Example", "3").unwrap();
        for index in 0..250 {
            builder.add_declaration(
                &addon,
                DefinitionKind::Event,
                &format!("example-{index}"),
                "Example event",
                "Synthetic",
            );
        }
        let profile = Profile::default().with_catalog(builder.finish());
        let result = analyze("on join:\n  stop", &profile);
        assert_eq!(result.hover_at(3).unwrap().title, "Вход игрока");
        assert!(!result.resource_limited);
    }

    #[test]
    fn repeated_docs_cannot_expand_unbounded_response() {
        use crate::{CatalogBuilder, CatalogSource, DefinitionKind};
        let mut builder = CatalogBuilder::default();
        let addon = CatalogSource::new("Example", "3").unwrap();
        builder.add_declaration(
            &addon,
            DefinitionKind::Effect,
            "paint cobble",
            "Paint",
            &"quoted \" ".repeat(55),
        );
        let profile = Profile::default().with_catalog(builder.finish());
        let source = format!("on join:\n{}", "  paint cobble\n".repeat(500));
        let result = analyze(&source, &profile);
        assert!(result.resource_limited);
        assert!(result.hover_bytes <= super::MAX_HOVER_BYTES);
        assert!(result.hover_at(source.find("paint").unwrap()).is_some());
        assert_eq!(result.folds.len(), 1);
    }

    #[test]
    fn known_conditions_and_properties_after_receiver_have_precise_hovers() {
        use crate::{CatalogBuilder, CatalogSource, DefinitionKind};
        let mut builder = CatalogBuilder::default();
        let source = CatalogSource::new("Example", "3").unwrap();
        builder.add_declaration(
            &source,
            DefinitionKind::Condition,
            "%players% (has|have) permission %strings%",
            "Permission",
            "Synthetic",
        );
        builder.add_declaration(
            &source,
            DefinitionKind::Expression,
            "%players%'[s] display name",
            "Display name",
            "Synthetic",
        );
        let text = "on join:\n  if player has permission \"sample\":\n    set {_name} to player's display name";
        let result = analyze(text, &Profile::default().with_catalog(builder.finish()));
        let condition = result
            .hover_at(text.find("has permission").unwrap())
            .unwrap();
        assert_eq!(&text[condition.range.clone()], "has permission");
        assert_eq!(condition.title, "Permission");
        let property = result.hover_at(text.find("display name").unwrap()).unwrap();
        assert_eq!(property.title, "Display name");
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn multiline_conditions_and_blocks_do_not_cascade_errors() {
        let text = "on join:\n  if:\n    player has permission \"sample\"\n  then run:\n    send \"ok\"\n  else:\n    stop\n  ###\n  if method \"a#b\" exists:\n  mixed block comment\n  ###\n  if method \"a#b\" exists:\n    stop";
        let result = analyze(text, &Profile::default());
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert!(result.highlights.iter().any(|entry| {
            entry.kind == HighlightKind::Comment
                && text[entry.range.clone()].contains("mixed block comment")
        }));
    }

    #[test]
    fn folds_preserve_parent_and_child_headers_and_hide_body_comments() {
        let source = "command /sample: # команда\r\n  trigger: # объяснение\r\n    if true:\r\n      stop # тело\r\non quit:\r\n  stop\r\n";
        let result = analyze(source, &Profile::default());
        let folded = &result.folds;
        assert_eq!(folded.len(), 4);
        assert_eq!(
            &source[folded[0].clone()],
            "\r\n  trigger: # объяснение\r\n    if true:\r\n      stop # тело"
        );
        assert_eq!(
            &source[folded[1].clone()],
            "\r\n    if true:\r\n      stop # тело"
        );
        assert_eq!(&source[folded[2].clone()], "\r\n      stop # тело");
        assert_eq!(&source[folded[3].clone()], "\r\n  stop");
    }

    #[test]
    fn string_borders_do_not_leak_across_lines() {
        let text = "on join:\n  send \"незавершённое\non quit:\n  stop\n";
        let result = analyze(text, &Profile::default());
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(
            result.diagnostics[0].reason,
            Some(DiagnosticReason::UnclosedString)
        );
        assert_eq!(result.folds.len(), 1);
        assert_eq!(&text[result.folds[0].clone()], "\n  stop");
    }
}
