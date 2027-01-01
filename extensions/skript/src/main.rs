use std::{
    io::{self, BufReader, BufWriter, Read, Write},
    path::PathBuf,
};

use msstudio_extensions::language as wire;
use msstudio_skript_extension::{
    CatalogLineDialect, CatalogSource, DiagnosticKind, DiagnosticReason as R, HighlightKind as H,
    Profile, analyze, complete, load_documentation_catalog,
};

const RELEASE_CATALOGS: &str =
    include_str!(concat!(env!("OUT_DIR"), "/skript-release-catalogs.json"));

type IndexDialects = std::collections::BTreeMap<&'static str, CatalogLineDialect>;

fn index_dialects() -> &'static IndexDialects {
    static TABLE: std::sync::OnceLock<IndexDialects> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        serde_json::from_str(option_env!("MSSTUDIO_SKRIPT_RELEASE_DIALECTS").unwrap_or("{}"))
            .unwrap_or_default()
    })
}

fn index_output(request: &wire::Request, dialects: &IndexDialects) -> wire::Output {
    let profile = request
        .profile
        .as_ref()
        .filter(|facts| facts.primary.name == "Skript")
        .map_or_else(Profile::default, |facts| {
            let version = &facts.primary.version;
            Profile::for_index(version, dialects.get(version.as_str()).copied())
        });
    wire::Output::Symbols(msstudio_skript_extension::document_symbols(
        &request.source,
        &profile,
    ))
}

struct CatalogPacks<'a> {
    directory: PathBuf,
    index: &'a str,
}

type ProfileIdentity = (String, String, Vec<(String, String)>);

fn profile_identity(facts: Option<&wire::InstalledProfile>) -> Option<ProfileIdentity> {
    let facts = facts?;
    let mut addons: Vec<_> = facts
        .addons
        .iter()
        .map(|plugin| (plugin.name.clone(), plugin.version.clone()))
        .collect();
    addons.sort_unstable();
    addons.dedup();
    Some((
        facts.primary.name.clone(),
        facts.primary.version.clone(),
        addons,
    ))
}

impl CatalogPacks<'_> {
    fn profile(&self, identity: &ProfileIdentity) -> Profile {
        let (name, version, addons) = identity;
        let sources: Vec<_> = std::iter::once((name.as_str(), version.as_str()))
            .chain(
                addons
                    .iter()
                    .map(|(name, version)| (name.as_str(), version.as_str())),
            )
            .filter_map(|(name, version)| CatalogSource::new(name, version))
            .collect();
        let (catalog, _selection) =
            load_documentation_catalog(&self.directory, &sources, self.index);
        Profile::from_installed(version, addons.iter().cloned()).with_catalog(catalog)
    }
}

fn main() -> io::Result<()> {
    let (input, output) = (io::stdin().lock(), io::stdout().lock());
    let packages = if RELEASE_CATALOGS == "[]" {
        None
    } else {
        std::env::current_exe().ok().and_then(|path| {
            path.parent().map(|directory| CatalogPacks {
                directory: directory.join("skript-catalogs"),
                index: RELEASE_CATALOGS,
            })
        })
    };
    serve(
        BufReader::new(input),
        BufWriter::new(output),
        packages.as_ref(),
    )
}

fn serve(
    mut input: impl Read,
    mut output: impl Write,
    packages: Option<&CatalogPacks<'_>>,
) -> io::Result<()> {
    let mut profile = Profile::default();
    let mut context = None;
    let mut loaded = false;
    while let Some(request) = wire::Request::read_frame(&mut input)? {
        if request.operation == wire::Operation::IndexDocument {
            let reply = wire::Response {
                api_version: wire::API_VERSION,
                snapshot: request.snapshot,
                output: index_output(&request, index_dialects()),
            };
            reply.write_frame(&mut output, &request)?;
            continue;
        }
        let identity = profile_identity(request.profile.as_ref());
        if context.as_ref() != Some(&identity) {
            // Отпускаем старую сборку сразу, даже когда новый документ пуст.
            // Номер UI-контекста не определяет неизменяемые языковые данные.
            profile = Profile::default();
            loaded = false;
            context = Some(identity);
        }
        let needs_profile = !request.source.trim().is_empty()
            || matches!(
                request.operation,
                wire::Operation::Complete { .. } | wire::Operation::CompleteWorkspace { .. }
            );
        if needs_profile && !loaded {
            profile = match (packages, context.as_ref().and_then(Option::as_ref)) {
                (Some(packs), Some(identity)) => packs.profile(identity),
                (_, Some((_, version, addons))) => {
                    Profile::from_installed(version, addons.iter().cloned())
                }
                _ => Profile::default(),
            };
            loaded = true;
        }
        let reply = wire::Response {
            api_version: wire::API_VERSION,
            snapshot: request.snapshot,
            output: answer(&request, &profile),
        };
        reply.write_frame(&mut output, &request)?;
    }
    Ok(())
}

fn answer(request: &wire::Request, profile: &Profile) -> wire::Output {
    match request.operation {
        wire::Operation::Analyze => {
            let result = analyze(&request.source, profile);
            let coverage = if result.resource_limited {
                wire::Coverage::ResourceLimit
            } else if result.catalog_is_partial {
                wire::Coverage::Partial
            } else {
                wire::Coverage::Complete
            };
            let hovers = result
                .hovers()
                .iter()
                .filter_map(|hover| {
                    Some(wire::Hover {
                        range: wire::Span::from_bytes(hover.range.clone())?,
                        title: hover.title.clone(),
                        detail: hover.detail.clone(),
                        documentation: hover.documentation.clone(),
                    })
                })
                .collect();
            wire::Output::Analysis(wire::Analysis {
                coverage,
                highlights: result
                    .highlights
                    .into_iter()
                    .filter_map(|item| {
                        Some(wire::Highlight {
                            range: wire::Span::from_bytes(item.range)?,
                            role: role(item.kind),
                        })
                    })
                    .collect(),
                diagnostics: result
                    .diagnostics
                    .into_iter()
                    .filter_map(|item| {
                        let severity = match item.kind {
                            DiagnosticKind::Syntax => wire::Severity::Error,
                            DiagnosticKind::Uncertain => wire::Severity::Warning,
                            DiagnosticKind::ResourceLimit | DiagnosticKind::Unavailable => {
                                return None;
                            }
                        };
                        let (code, message) = diagnostic(item.reason?);
                        Some(wire::Diagnostic {
                            range: wire::Span::from_bytes(item.range)?,
                            severity,
                            code: code.into(),
                            message: message.into(),
                        })
                    })
                    .collect(),
                folds: result
                    .folds
                    .into_iter()
                    .filter_map(wire::Span::from_bytes)
                    .collect(),
                hovers,
            })
        }
        wire::Operation::IndexDocument => unreachable!("индексатор не загружает справочник"),
        wire::Operation::Complete { caret } | wire::Operation::CompleteWorkspace { caret } => {
            let result = complete(&request.source, caret as usize, profile);
            let mut insertion = None;
            let completion = result.and_then(|result| {
                insertion =
                    result
                        .function_insertion
                        .and_then(|(range, prefix, append_parenthesis)| {
                            Some(wire::FunctionInsertion {
                                range: wire::Span::from_bytes(range)?,
                                prefix,
                                append_parenthesis,
                            })
                        });
                Some(wire::Completion {
                    range: wire::Span::from_bytes(result.range)?,
                    prefix: result.prefix,
                    candidates: result
                        .candidates
                        .into_iter()
                        .map(|candidate| wire::Candidate {
                            label: candidate.label,
                            insert: candidate.insert,
                            detail: candidate.detail,
                        })
                        .collect(),
                })
            });
            if matches!(request.operation, wire::Operation::CompleteWorkspace { .. }) {
                wire::Output::WorkspaceCompletion(wire::WorkspaceCompletion {
                    completion,
                    function_insertion: insertion,
                })
            } else {
                wire::Output::Completion(completion)
            }
        }
    }
}

fn role(value: H) -> wire::HighlightRole {
    use wire::HighlightRole as W;
    match value {
        H::Keyword => W::Keyword,
        H::String => W::String,
        H::Number => W::Number,
        H::Variable => W::Variable,
        H::Option => W::Option,
        H::Comment => W::Comment,
        H::Escape => W::Escape,
        H::Operator => W::Operator,
        H::Punctuation => W::Punctuation,
        H::Function => W::Function,
        H::Event => W::Event,
        H::Type => W::Type,
        H::Text => W::Text,
    }
}

fn diagnostic(reason: R) -> (&'static str, &'static str) {
    match reason {
        R::MixedIndentation => (
            "mixed_indent",
            "Нельзя смешивать пробелы и табуляцию в отступе.",
        ),
        R::WrongIndentation => ("indent", "Отступ не соответствует уровню блока."),
        R::UnexpectedIndentation => ("unexpected_indent", "Для отступа нет открытого блока."),
        R::MissingSectionColon => (
            "section_colon",
            "В конце заголовка блока ожидается двоеточие.",
        ),
        R::UnclosedString => ("unclosed_string", "Строка не закрыта кавычкой."),
        R::UnclosedVariable => (
            "unclosed_variable",
            "Ожидается закрывающая фигурная скобка переменной или параметра.",
        ),
        R::UnclosedInterpolation => (
            "unclosed_interpolation",
            "Подстановка в строке не закрыта знаком процента.",
        ),
        R::MissingExpression => ("missing_expression", "Ожидается выражение."),
        R::UnexpectedElse => (
            "unexpected_else",
            "Блок else должен продолжать if или else if на том же уровне.",
        ),
        R::UnsupportedSyntax => (
            "unsupported_syntax",
            "Не удалось статически подтвердить этот синтаксис.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use msstudio_extensions::language as wire;

    use super::serve;

    #[test]
    fn indexing_uses_only_exact_release_dialect_without_opening_a_catalog() {
        let request = wire::Request {
            api_version: wire::API_VERSION,
            snapshot: wire::Snapshot {
                request: 1,
                document: 2,
                context: 3,
            },
            source: "###\nfunction hidden():\n###".into(),
            operation: wire::Operation::IndexDocument,
            profile: Some(wire::InstalledProfile {
                primary: wire::InstalledPlugin {
                    name: "Skript".into(),
                    version: "fixture".into(),
                },
                addons: vec![],
                complete: true,
            }),
        };
        let run = |dialect| {
            let table = super::IndexDialects::from([("fixture", dialect)]);
            let wire::Output::Symbols(facts) = super::index_output(&request, &table) else {
                panic!("нет индекса");
            };
            facts.declarations.len()
        };
        assert_eq!(run(super::CatalogLineDialect::LegacyHash), 1);
        assert_eq!(run(super::CatalogLineDialect::QuotedHash), 0);
    }

    #[test]
    fn immutable_profile_identity_ignores_order_and_completeness_bookkeeping() {
        let fact = |name: &str, version: &str| wire::InstalledPlugin {
            name: name.into(),
            version: version.into(),
        };
        let build = |addons, complete| wire::InstalledProfile {
            primary: fact("Skript", "2.8.3"),
            addons,
            complete,
        };
        let a = build(vec![fact("A", "1"), fact("B", "2")], true);
        let b = build(vec![fact("B", "2"), fact("A", "1")], false);
        let c = build(vec![fact("A", "1"), fact("B", "3")], true);
        assert_eq!(
            super::profile_identity(Some(&a)),
            super::profile_identity(Some(&b))
        );
        assert_ne!(
            super::profile_identity(Some(&a)),
            super::profile_identity(Some(&c))
        );
    }

    #[test]
    fn exact_pin_controls_suggestions_even_if_context_number_is_reused() {
        use sha2::{Digest, Sha256};
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };

        let sequence = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "msstudio-skript-packs-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _scratch = Scratch(directory.clone());
        let documented = br#"{
            "schema":"msstudio.skript.catalog.v1",
            "source":{"name":"Skript","version":"2.8.3","tag":"fixture-2.8.3","license":"CC0-1.0"},
            "effects":[{"name":"Paint","patterns":["paint cobblestone"],"description":"Synthetic"}]
        }"#;
        let file = "Skript@2.8.3.json";
        fs::write(directory.join(file), documented).unwrap();
        use std::fmt::Write as _;
        let mut sha = String::new();
        for byte in Sha256::digest(documented) {
            write!(&mut sha, "{byte:02x}").unwrap();
        }
        let manifest = format!(
            r#"[{{"name":"Skript","version":"2.8.3","file":"{file}","sha256":"{sha}","reference":"Fixture"}}]"#
        );
        let packages = super::CatalogPacks {
            directory,
            index: &manifest,
        };
        let build = |version: &str, request, context| wire::Request {
            api_version: wire::API_VERSION,
            snapshot: wire::Snapshot {
                request,
                document: 1,
                context,
            },
            source: "on join:\n  paint c".into(),
            operation: wire::Operation::Complete { caret: 18 },
            profile: Some(wire::InstalledProfile {
                primary: wire::InstalledPlugin {
                    name: "Skript".into(),
                    version: version.into(),
                },
                addons: Vec::new(),
                complete: true,
            }),
        };
        let first = build("2.8.3", 1, 21);
        let next = build("2.8.4", 2, 21);
        let mut bytes = Vec::new();
        first.write_frame(&mut bytes).unwrap();
        next.write_frame(&mut bytes).unwrap();
        let mut output = Vec::new();
        serve(Cursor::new(bytes), &mut output, Some(&packages)).unwrap();
        let mut source = Cursor::new(output);
        let count = |response: wire::Response| {
            let wire::Output::Completion(Some(list)) = response.output else {
                panic!("нет результата дополнения");
            };
            list.candidates.len()
        };
        assert_eq!(
            count(
                wire::Response::read_frame(&mut source, &first)
                    .unwrap()
                    .unwrap()
            ),
            1
        );
        assert_eq!(
            count(
                wire::Response::read_frame(&mut source, &next)
                    .unwrap()
                    .unwrap()
            ),
            0
        );
    }

    #[test]
    fn wire_replies_to_two_requests_and_keeps_correlation() {
        let mut input = Vec::new();
        let requests = [
            wire::Request {
                api_version: wire::API_VERSION,
                snapshot: wire::Snapshot {
                    request: 1,
                    document: 17,
                    context: 91,
                },
                source: "on join:\n  set {_x} to\n".into(),
                profile: None,
                operation: wire::Operation::Analyze,
            },
            wire::Request {
                api_version: wire::API_VERSION,
                snapshot: wire::Snapshot {
                    request: 2,
                    document: 18,
                    context: 91,
                },
                source: "on jo".into(),
                profile: None,
                operation: wire::Operation::Complete { caret: 5 },
            },
        ];
        for request in &requests {
            request.write_frame(&mut input).unwrap();
        }
        let mut output = Vec::new();
        serve(Cursor::new(input), &mut output, None).unwrap();
        let mut frames = Cursor::new(output);
        let first = wire::Response::read_frame(&mut frames, &requests[0])
            .unwrap()
            .unwrap();
        let wire::Output::Analysis(analysis) = first.output else {
            panic!("ожидался анализ");
        };
        assert_eq!(analysis.diagnostics[0].code, "missing_expression");
        let second = wire::Response::read_frame(&mut frames, &requests[1])
            .unwrap()
            .unwrap();
        let wire::Output::Completion(Some(completion)) = second.output else {
            panic!("ожидалось дополнение");
        };
        assert!(
            completion
                .candidates
                .iter()
                .any(|entry| entry.insert == "on join:")
        );
        assert!(
            wire::Response::read_frame(&mut frames, &requests[1])
                .unwrap()
                .is_none()
        );
    }
}
