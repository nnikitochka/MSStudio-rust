//! Проекция подтверждённых межфайловых функций на штатные подсказки,
//! подсветку и переходы. Файловые пути добавляет только host. Выполняется
//! на интерактивном worker, по ограниченным фактам (не по текстам скриптов).
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{
    project_io::language_workspace::WorkspaceSymbols,
    workspace::{
        HoconUsageDeclaration, HoconUsageLenses, HoconUsageSite, LanguageLink, PreviewText,
    },
};
use msstudio_extensions::language as wire;

#[derive(Clone)]
pub(crate) struct WorkspaceContext {
    pub snapshot: Arc<WorkspaceSymbols>,
    pub path: Arc<Path>,
}

const MAX_USAGE_SITES: usize = 2_048;
const MAX_SAME_NAME: usize = 128;
static NEXT_LENS: AtomicU64 = AtomicU64::new(1);

impl WorkspaceContext {
    pub(super) fn analyze(
        &self,
        preview: &PreviewText,
        analysis: &mut wire::Analysis,
    ) -> Option<(Vec<LanguageLink>, HoconUsageLenses)> {
        let current = self.snapshot.documents.get(&self.path)?;
        let symbols = &current.symbols;
        let mut definitions = BTreeMap::<&str, Vec<(&Path, &wire::FunctionDeclaration)>>::new();
        let wanted: BTreeSet<_> = symbols
            .calls
            .iter()
            .map(|call| call.name.as_str())
            .chain(symbols.declarations.iter().map(|d| d.name.as_str()))
            .collect();
        let empty = |complete| HoconUsageLenses {
            stamp: NEXT_LENS.fetch_add(1, Ordering::Relaxed),
            path: self.path.clone(),
            declarations: Vec::new(),
            declarations_complete: symbols.declarations_complete,
            complete,
        };
        if wanted.is_empty() {
            return Some((Vec::new(), empty(self.snapshot.complete)));
        }
        let mut complete = self.snapshot.complete
            && self
                .snapshot
                .documents
                .values()
                .all(|file| file.symbols.complete);
        for (path, file) in &self.snapshot.documents {
            for declaration in &file.symbols.declarations {
                if !wanted.contains(declaration.name.as_str()) {
                    continue;
                }
                let bucket = definitions.entry(&declaration.name).or_default();
                if bucket.len() <= MAX_SAME_NAME {
                    bucket.push((path.as_ref(), declaration));
                }
            }
        }
        let mut declarations = symbols
            .declarations
            .iter()
            .map(|declaration| {
                let range = declaration.range.bytes();
                HoconUsageDeclaration {
                    complete,
                    line: preview.line_index(range.start),
                    range,
                    usages: Vec::new(),
                }
            })
            .collect::<Vec<_>>();
        let mut painted = Vec::new();
        let mut hovers = Vec::new();
        let mut links = Vec::new();
        let mut nsites = 0;
        for (path, file) in &self.snapshot.documents {
            for call in &file.symbols.calls {
                let Some(bucket) = definitions.get(call.name.as_str()) else {
                    continue;
                };
                if bucket.len() > MAX_SAME_NAME {
                    complete = false;
                    continue;
                }
                let Some(chosen) =
                    wire::resolve_function(call, bucket, path.as_ref(), file.symbols.policy)
                else {
                    if bucket.iter().any(|(path, _)| *path == self.path.as_ref()) {
                        complete = false;
                    }
                    continue;
                };
                let (destination, target) = bucket[chosen];
                // При неполном наборе файлов другая глобальная декларация
                // могла изменить решение. Локальная принадлежит только файлу.
                if (target.local && !file.symbols.declarations_complete)
                    || (!target.local && !self.snapshot.complete)
                {
                    continue;
                }
                if path == &self.path {
                    let Some((owned_path, target_file)) =
                        self.snapshot.documents.get_key_value(destination)
                    else {
                        continue;
                    };
                    painted.push(wire::Highlight {
                        range: call.range,
                        role: wire::HighlightRole::Function,
                    });
                    hovers.push(wire::Hover {
                        range: call.range,
                        title: target.name.clone(),
                        detail: target.signature.clone(),
                        documentation: String::new(),
                    });
                    links.push(LanguageLink {
                        source: call.range.bytes(),
                        target: target.range.bytes(),
                        path: owned_path.clone(),
                        version: target_file.version,
                    });
                }
                if destination == self.path.as_ref() {
                    let Ok(index) = declarations
                        .binary_search_by_key(&(target.range.start as usize), |d| d.range.start)
                    else {
                        continue;
                    };
                    if nsites >= MAX_USAGE_SITES {
                        declarations[index].complete = false;
                        continue;
                    }
                    nsites += 1;
                    declarations[index].usages.push(HoconUsageSite {
                        path: path.clone(),
                        range: call.range.bytes(),
                        line: call.line as usize,
                        column: call.column as usize,
                        preview: Arc::from(call.name.as_str()),
                        preview_match: 0..call.name.len(),
                        version: file.version,
                    });
                }
            }
        }
        // Поставщик выделяет отдельные токены. Сохраняем его декорации
        // вокруг пользовательского имени, даже если исходный span был шире.
        overlay_highlights(&mut analysis.highlights, painted);
        if !hovers.is_empty() {
            let mut merged = Vec::with_capacity(analysis.hovers.len() + hovers.len());
            let mut next = 0;
            for hover in analysis.hovers.drain(..) {
                while next < hovers.len() && hovers[next].range.end <= hover.range.start {
                    next += 1;
                }
                if hovers
                    .get(next)
                    .is_none_or(|h| h.range.start >= hover.range.end)
                {
                    merged.push(hover);
                }
            }
            merged.extend(hovers);
            merged.sort_unstable_by_key(|h| h.range.start);
            analysis.hovers = merged;
        }
        Some((
            links,
            HoconUsageLenses {
                declarations,
                ..empty(complete)
            },
        ))
    }

    pub(super) fn complete(&self, data: wire::WorkspaceCompletion) -> Option<wire::Completion> {
        let Some(slot) = data.function_insertion else {
            return data.completion;
        };
        // Иначе один общий диапазон look-up мог бы затереть лишний текст.
        let ordinary = data.completion.filter(|c| !c.candidates.is_empty());
        if ordinary
            .as_ref()
            .is_some_and(|c| c.range != slot.range || c.prefix != slot.prefix)
        {
            return ordinary;
        }
        let mut completion = ordinary.unwrap_or_else(|| wire::Completion {
            range: slot.range,
            prefix: slot.prefix.clone(),
            candidates: Vec::new(),
        });
        let mut seen: BTreeSet<String> = completion
            .candidates
            .iter()
            .map(|c| c.insert.clone())
            .collect();
        let prefix = slot.prefix.as_bytes();
        'documents: for (path, file) in &self.snapshot.documents {
            for declaration in &file.symbols.declarations {
                if completion.candidates.len() >= wire::MAX_CANDIDATES {
                    break 'documents;
                }
                if (declaration.local && path != &self.path)
                    || !declaration
                        .name
                        .as_bytes()
                        .get(..prefix.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
                {
                    continue;
                }
                let mut insert = declaration.name.clone();
                if slot.append_parenthesis {
                    insert.push('(');
                }
                if seen.insert(insert.clone()) {
                    completion.candidates.push(wire::Candidate {
                        label: declaration.name.clone(),
                        insert,
                        detail: declaration.signature.clone(),
                    });
                }
            }
        }
        (!completion.candidates.is_empty()).then_some(completion)
    }
}

pub(super) fn retain_pending_function_colors(preview: &PreviewText, data: &mut wire::Analysis) {
    use crate::workspace::SyntaxAnalysis;
    let Some(SyntaxAnalysis::Provider(_, old)) = preview.highlight_analysis() else {
        return;
    };
    let mut previous = Vec::new();
    for token in &old.syntax.highlights {
        if token.kind != wire::HighlightRole::Function {
            continue;
        }
        let Some(range) = wire::Span::from_bytes(token.range.clone()) else {
            continue;
        };
        let Some(_) = preview.text.get(range.bytes()) else {
            continue;
        };
        let start = data
            .highlights
            .partition_point(|h| h.range.end <= range.start);
        // Новый локальный разбор уже доказал, что это не комментарий,
        // строка или другой токен с собственной семантикой.
        if data.highlights[start..]
            .iter()
            .take_while(|h| h.range.start < range.end)
            .all(|h| {
                matches!(
                    h.role,
                    wire::HighlightRole::Text | wire::HighlightRole::Function
                )
            })
        {
            previous.push(wire::Highlight {
                range,
                role: wire::HighlightRole::Function,
            });
        }
    }
    overlay_highlights(&mut data.highlights, previous);
}

fn overlay_highlights(base: &mut Vec<wire::Highlight>, overlay: Vec<wire::Highlight>) {
    if overlay.is_empty() {
        return;
    }
    let mut result = Vec::with_capacity(base.len() + overlay.len());
    let mut first = 0;
    for token in base.drain(..) {
        while first < overlay.len() && overlay[first].range.end <= token.range.start {
            first += 1;
        }
        let mut start = token.range.start;
        for cover in overlay[first..]
            .iter()
            .take_while(|h| h.range.start < token.range.end)
        {
            if cover.range.start > start {
                result.push(wire::Highlight {
                    range: wire::Span {
                        start,
                        end: cover.range.start,
                    },
                    role: token.role,
                });
            }
            start = start.max(cover.range.end);
        }
        if start < token.range.end {
            result.push(wire::Highlight {
                range: wire::Span {
                    start,
                    end: token.range.end,
                },
                role: token.role,
            });
        }
    }
    result.extend(overlay);
    result.sort_unstable_by_key(|h| h.range.start);
    *base = result;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project_io::language_workspace::WorkspaceFile, workspace::HoconDependencyVersion};

    fn document(declaration: Option<(&str, bool)>, call: Option<&str>) -> WorkspaceFile {
        let span = |name: &str| wire::Span::from_bytes(0..name.len()).unwrap();
        WorkspaceFile {
            version: HoconDependencyVersion::Disk([1; 32]),
            symbols: Arc::new(wire::DocumentSymbols {
                policy: wire::FunctionPolicy {
                    local: true,
                    overloads: true,
                },
                complete: true,
                declarations_complete: true,
                declarations: declaration
                    .into_iter()
                    .map(|(name, local)| wire::FunctionDeclaration {
                        name: name.into(),
                        range: span(name),
                        local,
                        parameters: Vec::new(),
                        signature: format!("function {name}()"),
                    })
                    .collect(),
                calls: call
                    .into_iter()
                    .map(|name| wire::FunctionCall {
                        name: name.into(),
                        range: span(name),
                        line: 0,
                        column: 0,
                        arguments: Vec::new(),
                    })
                    .collect(),
            }),
        }
    }

    fn context(files: &[(&str, WorkspaceFile)], current: &str, complete: bool) -> WorkspaceContext {
        WorkspaceContext {
            snapshot: Arc::new(WorkspaceSymbols {
                generation: 1,
                complete,
                documents: files
                    .iter()
                    .map(|(p, f)| (Arc::from(Path::new(p)), f.clone()))
                    .collect(),
            }),
            path: Arc::from(Path::new(current)),
        }
    }

    fn analysis() -> wire::Analysis {
        wire::Analysis {
            coverage: wire::Coverage::Partial,
            highlights: vec![],
            diagnostics: vec![],
            folds: vec![],
            hovers: vec![],
        }
    }

    #[test]
    fn exact_global_call_adds_color_hover_link_and_only_its_own_reverse_usages() {
        let files = [
            ("defs.sk", document(Some(("foo", false)), None)),
            ("calls.sk", document(None, Some("foo"))),
            ("private.sk", document(Some(("foo", true)), Some("foo"))),
            ("case.sk", document(None, Some("Foo"))),
        ];
        let ctx = context(&files, "calls.sk", true);
        let text = PreviewText::for_path("foo()".into(), Path::new("calls.sk"));
        let mut data = analysis();
        data.highlights.push(wire::Highlight {
            range: wire::Span { start: 0, end: 5 },
            role: wire::HighlightRole::Text,
        });
        let (links, _) = ctx.analyze(&text, &mut data).unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(&*links[0].path, Path::new("defs.sk"));
        assert_eq!(links[0].target, 0..3);
        assert_eq!(data.highlights[0].role, wire::HighlightRole::Function);
        assert_eq!(data.highlights[1].range.bytes(), 3..5);
        assert_eq!(data.hover_at(0).unwrap().detail, "function foo()");
        assert!(data.diagnostics.is_empty());

        let ctx = context(&files, "defs.sk", true);
        let (_, lens) = ctx.analyze(&text, &mut analysis()).unwrap();
        assert_eq!(lens.declarations[0].usages.len(), 1);
        assert_eq!(
            lens.declarations[0].usages[0].path.as_ref(),
            Path::new("calls.sk")
        );
    }

    #[test]
    fn partial_body_preserves_proven_positive_links_but_does_not_claim_exact_usage_count() {
        let mut partial = document(None, Some("foo"));
        Arc::make_mut(&mut partial.symbols).complete = false;
        let files = [
            ("one.sk", document(Some(("foo", false)), None)),
            ("calls.sk", partial),
        ];
        let text = PreviewText::for_path("foo()".into(), Path::new("one.sk"));
        let ctx = context(&files, "calls.sk", true);
        assert_eq!(ctx.analyze(&text, &mut analysis()).unwrap().0.len(), 1);
        let ctx = context(&files, "one.sk", true);
        let (_, usage) = ctx.analyze(&text, &mut analysis()).unwrap();
        assert_eq!(usage.declarations[0].usages.len(), 1);
        assert!(!usage.complete);
    }

    #[test]
    fn unknown_or_conflicting_globals_dont_get_navigation_or_false_error() {
        let files = [
            ("one.sk", document(Some(("foo", false)), None)),
            ("two.sk", document(Some(("foo", false)), None)),
            ("calls.sk", document(None, Some("foo"))),
        ];
        let text = PreviewText::for_path("foo()".into(), Path::new("calls.sk"));
        for ctx in [
            context(&files, "calls.sk", true),
            context(&files[1..], "calls.sk", false),
        ] {
            let mut data = analysis();
            let (links, _) = ctx.analyze(&text, &mut data).unwrap();
            assert!(links.is_empty() && data.hovers.is_empty() && data.diagnostics.is_empty());
        }
    }

    #[test]
    fn completion_respects_provider_insert_range_private_visibility_and_name_case() {
        let files = [
            ("one.sk", document(Some(("foo", false)), None)),
            ("two.sk", document(Some(("Foo", false)), None)),
            ("private.sk", document(Some(("food", true)), None)),
            ("calls.sk", document(None, Some("foo"))),
        ];
        let ctx = context(&files, "calls.sk", true);
        let mut out = ctx
            .complete(wire::WorkspaceCompletion {
                completion: None,
                function_insertion: Some(wire::FunctionInsertion {
                    range: wire::Span { start: 0, end: 2 },
                    prefix: "FO".into(),
                    append_parenthesis: false,
                }),
            })
            .unwrap();
        out.candidates.sort_by(|a, b| a.insert.cmp(&b.insert));
        let replaced = ctx
            .complete(wire::WorkspaceCompletion {
                completion: Some(wire::Completion {
                    range: wire::Span { start: 0, end: 9 },
                    prefix: "return fo".into(),
                    candidates: Vec::new(),
                }),
                function_insertion: Some(wire::FunctionInsertion {
                    range: wire::Span { start: 7, end: 9 },
                    prefix: "fo".into(),
                    append_parenthesis: true,
                }),
            })
            .unwrap();
        assert_eq!(replaced.range.bytes(), 7..9);
        assert!(replaced.candidates.iter().any(|c| c.insert == "foo("));
        assert_eq!(out.range.bytes(), 0..2);
        assert_eq!(
            out.candidates
                .iter()
                .map(|c| &*c.insert)
                .collect::<Vec<_>>(),
            ["Foo", "foo"]
        );
        assert!(
            ctx.complete(wire::WorkspaceCompletion {
                completion: None,
                function_insertion: None
            })
            .is_none()
        );
    }
}
