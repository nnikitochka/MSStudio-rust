//! Локальный структурный граф HOCON: никаких чтений ФС, сети или окружения.
//! Хранилище проекта поставляет только явно запрошенные снимки внутри одной сборки.
use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use super::{
    Builder, Definition, Field, IncludeTarget, Node, ReferenceTarget, Resource, narrow, path, widen,
};
use crate::{
    hocon::{HoconAnalysis, HoconDiagnostic, completion, lexer::Token},
    syntax::{MAX_HIGHLIGHTS, MAX_SOURCE_BYTES},
};
#[path = "resolver/facts.rs"]
mod facts;
#[path = "resolver/unused_includes.rs"]
mod unused_includes;
pub use facts::{DocumentFacts, FACTS_VERSION, parse_facts};
use facts::{Event, Local};

const MAX_DOCUMENTS: usize = 64;
const MAX_INCLUSIONS: usize = 512;
const MAX_DEPTH: usize = 32;
// Бюджет применяется к каждому разворачиванию, а не только к уникальным файлам.
const MAX_EXPANDED_BYTES: usize = 4 * 1024 * 1024;

/// Вызывающий код предпочтительно поставляет сохранённый индекс совпадающей версии.
/// Missing — точно нет файла. Ошибка чтения, небезопасный путь и неподдерживаемый
/// источник не доказывают отсутствия объявления.
pub enum Load {
    Facts(Arc<DocumentFacts>),
    Text(Arc<str>),
    Missing,
    Unknown,
}
type Loader<'a> = dyn FnMut(&Path, usize) -> Load + 'a;

pub(in crate::hocon) struct Input<'a> {
    path: &'a Path,
    inspect_unused: bool,
    load: &'a mut Loader<'a>,
}

pub fn analyze(
    root_relative: &Path,
    source: &str,
    load: impl FnMut(&Path, usize) -> Load,
) -> HoconAnalysis {
    analyze_with_inspections(root_relative, source, true, load)
}

/// Не выдаём доказательство избыточности, если редактор не может получать
/// изменения этой сборки. Обычные переходы и подстановки продолжают работать.
pub fn analyze_with_inspections(
    root_relative: &Path,
    source: &str,
    inspect_unused: bool,
    mut load: impl FnMut(&Path, usize) -> Load,
) -> HoconAnalysis {
    crate::hocon::analyze_with(
        source,
        Some(Input {
            path: root_relative,
            inspect_unused,
            load: &mut load,
        }),
    )
}

type References = (Vec<ReferenceTarget>, Vec<HoconDiagnostic>);
type IncludeSources<'a> = (&'a str, &'a [Resource], bool);

pub(in crate::hocon) fn resolve(
    input: &mut Input<'_>,
    local: Builder,
    source: &str,
    tokens: &[Token],
    deadline: Instant,
    dependencies: &mut Vec<PathBuf>,
    (resources, includes): (&[Resource], &mut Vec<IncludeTarget>),
) -> Option<References> {
    if !root_path_ok(input.path) {
        return local.finish(source, tokens, deadline);
    }
    let facts = facts::from_builder(local, source, tokens, deadline)?;
    let (references, _, targets) = resolve_facts(
        input.path,
        &facts,
        input.load,
        deadline,
        dependencies,
        None,
        Some((source, resources, input.inspect_unused)),
    )?;
    *includes = targets;
    Some(references)
}

/// Структурный поиск по индексированному файлу использует точно тот же выбор
/// объявления, что Ctrl+клик при открытии этого файла. Не читает ФС.
pub fn indexed_references(
    root: &Path,
    facts: &DocumentFacts,
    also_imported: bool,
    mut load: impl FnMut(&Path, usize) -> Load,
) -> Option<IndexedReferences> {
    if !root_path_ok(root) {
        return None;
    }
    let mut dependencies = Vec::new();
    let ((targets, _), uncertain, _) = resolve_facts(
        root,
        facts,
        &mut load,
        Instant::now() + crate::syntax::PHASE_BUDGET,
        &mut dependencies,
        Some(also_imported),
        None,
    )?;
    Some(IndexedReferences {
        dependencies,
        targets,
        uncertain,
    })
}

pub struct IndexedReferences {
    dependencies: Vec<PathBuf>,
    targets: Vec<ReferenceTarget>,
    /// Имена неразрешённых частей. Не приписываем их одноимённому ключу.
    pub uncertain: Vec<String>,
}

impl IndexedReferences {
    pub fn targets<'a>(
        &'a self,
        root: &'a Path,
    ) -> impl Iterator<Item = (&'a Path, &'a ReferenceTarget)> {
        self.targets.iter().map(move |target| {
            let path = usize::from(target.document())
                .checked_sub(1)
                .map_or(root, |index| self.dependencies[index].as_path());
            (path, target)
        })
    }
}

fn resolve_facts(
    root: &Path,
    facts: &DocumentFacts,
    load: &mut Loader<'_>,
    deadline: Instant,
    dependencies: &mut Vec<PathBuf>,
    trace_uncertain: Option<bool>,
    include_sources: Option<IncludeSources<'_>>,
) -> Option<(References, Vec<String>, Vec<IncludeTarget>)> {
    let mut graph = Graph::new(root, facts, load, deadline, dependencies);
    if include_sources.is_none() || !facts.queries().is_empty() {
        graph.expand(facts, 0, 0)?;
    }
    let inspect_unused =
        include_sources.is_some_and(|(_, _, inspect)| inspect) && facts.inspects_local_include();
    let includes = match include_sources {
        Some((source, resources, _)) => graph.include_targets(source, resources, inspect_unused)?,
        None => Vec::new(),
    };
    let (references, uncertain) = graph.finish(facts, trace_uncertain, inspect_unused)?;
    Some((references, uncertain, includes))
}

pub struct SubstitutionCompletion {
    pub range: Range<usize>,
    pub prefix: String,
    pub candidates: Vec<String>,
}

/// Подстановка должна находиться в грамматической позиции значения. Для
/// незавершённого сегмента строим один временный проверочный снимок; его
/// объявление/владелец и развёрнутые include разбираются штатным графом.
pub fn complete_substitution(
    root: &Path,
    source: &str,
    caret: usize,
    mut load: impl FnMut(&Path, usize) -> Load,
) -> Option<SubstitutionCompletion> {
    if !root_path_ok(root) {
        return None;
    }
    let deadline = Instant::now() + crate::syntax::PHASE_BUDGET;
    let context = completion::context(source, caret, deadline)?;
    let (mut probe, marker) = context.probe(source)?;
    let facts = if let Some(facts) = facts::parse_before(&probe, deadline) {
        facts
    } else {
        completion::close_unfinished_containers(&mut probe, deadline)?;
        facts::parse_before(&probe, deadline)?
    };
    let (query, active) = facts.queries().iter().find_map(|query| {
        query
            .parts
            .iter()
            .position(|part| widen(&part.range) == marker)
            .map(|active| (query, active))
    })?;
    // Родительский путь берём прямо из подтверждённого запроса грамматики,
    // включая пробельные и экранированные части. Не декодируем его повторно.
    let parents = query.parts[..active]
        .iter()
        .map(|part| part.name.clone())
        .collect();
    let mut dependencies = Vec::new();
    let mut graph = Graph::new(root, &facts, &mut load, deadline, &mut dependencies);
    graph.expand(&facts, 0, 0)?;
    graph.index.prepare();
    let owner = query
        .owner_at
        .and_then(|at| graph.root_fields.get(&at).copied().flatten());
    let candidates = graph.index.completion_keys(parents, owner, deadline)?;
    Some(SubstitutionCompletion {
        range: context.range,
        prefix: context.prefix,
        candidates,
    })
}

#[derive(Clone)]
enum Source {
    Ready(Arc<DocumentFacts>),
    /// Файл проверен чтением, но его объявления нельзя использовать.
    PresentUnparsed,
    // Готовая навигация не зависит от успеха вторичной инспекции. Удерживаем
    // уже считанные байты строго до её завершения в пределах бюджета графа.
    Inspect(Arc<str>),
    Missing,
    Unknown,
}
struct Address {
    document: u16,
    range: Range<u32>,
}
struct Graph<'a> {
    load: &'a mut Loader<'a>,
    root: &'a Path,
    deadline: Instant,
    dependencies: &'a mut Vec<PathBuf>,
    sources: Vec<Source>,
    stack: Vec<u16>,
    occurrences: usize,
    expanded_bytes: usize,
    inspected_bytes: usize,
    // Единственный порядок для всех операций, физический адрес хранится отдельно.
    index: Builder,
    addresses: Vec<Address>,
    root_fields: BTreeMap<u32, Option<Field>>,
}

impl Graph<'_> {
    fn new<'a>(
        root: &'a Path,
        facts: &DocumentFacts,
        load: &'a mut Loader<'a>,
        deadline: Instant,
        dependencies: &'a mut Vec<PathBuf>,
    ) -> Graph<'a> {
        Graph {
            load,
            root,
            deadline,
            dependencies,
            sources: Vec::new(),
            stack: vec![0],
            occurrences: 0,
            expanded_bytes: 0,
            inspected_bytes: facts.source_bytes(),
            index: Builder::default(),
            addresses: Vec::new(),
            root_fields: facts
                .queries()
                .iter()
                .filter_map(|q| q.owner_at.map(|at| (at, None)))
                .collect(),
        }
    }

    fn expand(&mut self, facts: &DocumentFacts, document: u16, scope: usize) -> Option<()> {
        self.expanded_bytes = self.expanded_bytes.checked_add(facts.source_bytes())?;
        if self.expanded_bytes > MAX_EXPANDED_BYTES || Instant::now() >= self.deadline {
            return None;
        }
        let mut keys = vec![None; facts.names().len() + 1];
        keys[0] = Some(scope);
        for (i, event) in facts.events().iter().enumerate() {
            if i % 128 == 0 && Instant::now() >= self.deadline {
                return None;
            }
            match event {
                Event::Define { key, range, shape } => {
                    let k = usize::from(*key);
                    let name = &facts.names()[k.checked_sub(1)?];
                    let parent = keys[usize::from(name.parent)]?;
                    let node = if let Some(node) = keys[k] {
                        node
                    } else if let Some(&node) = self.index.nodes[parent].children.get(&name.name) {
                        node
                    } else {
                        let node = self.index.nodes.len();
                        self.index.nodes.push(Node::default());
                        self.index.nodes[parent]
                            .children
                            .insert(name.name.clone(), node);
                        node
                    };
                    keys[k] = Some(node);
                    let pos = self.address(document, range.clone())?;
                    let definitions = &mut self.index.nodes[node].definitions;
                    if document == 0
                        && let Some(slot) = self.root_fields.get_mut(&range.start)
                    {
                        *slot = Some(Field {
                            node,
                            index: definitions.len(),
                        });
                    }
                    definitions.push(Definition {
                        range: pos..pos + 1,
                        shape: *shape,
                        after_replacement: 0,
                        after_opaque: None,
                    });
                }
                Event::Include {
                    scope,
                    required,
                    resource,
                    ..
                } => {
                    let target = keys[usize::from(*scope)]?;
                    self.include(document, target, resource, *required)?;
                }
            }
        }
        Some(())
    }

    fn address(&mut self, document: u16, range: Range<u32>) -> Option<u32> {
        if self.addresses.len() >= MAX_HIGHLIGHTS {
            return None;
        }
        let order = self.addresses.len() as u32;
        self.addresses.push(Address { document, range });
        Some(order)
    }

    fn opaque(&mut self, scope: usize) -> Option<()> {
        let marker = self.address(0, 0..0)?;
        self.index.nodes[scope].includes.push(marker);
        Some(())
    }

    fn include(
        &mut self,
        document: u16,
        scope: usize,
        resource: &Local,
        required: bool,
    ) -> Option<()> {
        self.occurrences += 1;
        if self.occurrences > MAX_INCLUSIONS {
            return None;
        }
        let from = if document == 0 {
            self.root
        } else {
            &self.dependencies[usize::from(document) - 1]
        };
        let Some(local) = local_path(from, resource) else {
            return self.opaque(scope);
        };
        // ConfigFactory.parse{File,Resources}AnySyntax: при отсутствии суффикса
        // conf > json > properties. Если не понимаем нижний формат, он не скрывает
        // доказанное более позднее определение, но и не вызывает ложную ошибку.
        let mut present = false;
        for path in include_candidates(&local) {
            if path == self.root {
                self.opaque(scope)?;
                present = true;
                continue;
            }
            let (id, source) = self.fetch(path, true, false)?;
            match source {
                Source::Missing => {}
                Source::PresentUnparsed | Source::Inspect(_) | Source::Unknown => {
                    self.opaque(scope)?;
                    present = true;
                }
                Source::Ready(facts) => {
                    present = true;
                    if self.stack.len() >= MAX_DEPTH || self.stack.contains(&id) {
                        self.opaque(scope)?;
                    } else {
                        self.stack.push(id);
                        self.expand(&facts, id, scope)?;
                        self.stack.pop();
                    }
                }
            }
        }
        if !present && (required || matches!(resource, Local::Sibling(_))) {
            // required исчез; у bare include возможен classpath fallback.
            self.opaque(scope)?;
        }
        Some(())
    }

    fn include_targets(
        &mut self,
        source: &str,
        resources: &[Resource],
        inspect: bool,
    ) -> Option<Vec<IncludeTarget>> {
        if resources.len() > MAX_INCLUSIONS {
            return None;
        }
        let mut targets = Vec::new();
        for resource in resources {
            if Instant::now() >= self.deadline {
                return None;
            }
            let range = match resource {
                Resource::Sibling(range) | Resource::File(range) => range,
                Resource::External => continue,
            };
            let raw = &source[range.clone()];
            // Подсветка и жест относятся к аргументу на одной визуальной строке.
            if raw.contains(['\n', '\r']) {
                continue;
            }
            let quotes = if raw.starts_with("\"\"\"") { 3 } else { 1 };
            let source_range = narrow(range.start + quotes..range.end - quotes);
            let Some(local) = local_path(self.root, &Local::decode(source, resource)) else {
                continue;
            };
            let mut selected = None;
            for path in include_candidates(&local) {
                // Текущий файл не даёт перехода и делает выбор суффикса неоднозначным.
                if path == self.root {
                    selected = None;
                    break;
                }
                let (document, evidence) = self.fetch(path, false, inspect)?;
                match evidence {
                    Source::Missing => {}
                    Source::Ready(_) | Source::PresentUnparsed | Source::Inspect(_)
                        if selected.is_none() =>
                    {
                        selected = Some(document);
                    }
                    _ => {
                        // Без суффикса HOCON может включать несколько документов.
                        // Нельзя выдавать один из них за единственный результат.
                        selected = None;
                        break;
                    }
                }
            }
            if let Some(document) = selected {
                targets.push(IncludeTarget {
                    document,
                    source: source_range,
                });
            }
        }
        Some(targets)
    }

    /// Открытие файла не требует разбирать его определения или вложенные include.
    fn fetch(&mut self, path: PathBuf, expand: bool, inspect: bool) -> Option<(u16, Source)> {
        if let Some(i) = self.dependencies.iter().position(|p| p == &path) {
            return Some((i as u16 + 1, self.sources[i].clone()));
        }
        if self.dependencies.len() >= MAX_DOCUMENTS || Instant::now() >= self.deadline {
            return None;
        }
        let budget = MAX_SOURCE_BYTES
            .min(MAX_EXPANDED_BYTES.saturating_sub(self.expanded_bytes.max(self.inspected_bytes)));
        let properties = path.extension().is_some_and(|ext| ext == "properties");
        let loaded = if budget == 0 {
            Load::Unknown
        } else {
            (self.load)(&path, budget)
        };
        if let Load::Text(text) = &loaded {
            // Отбракованный, неподдержанный или синтаксически неверный снимок
            // тоже потребил байты: его нельзя бесплатно читать по всему графу.
            self.inspected_bytes = self.inspected_bytes.saturating_add(text.len().min(budget));
        }
        let source = match loaded {
            Load::Facts(facts) if !properties && facts.source_bytes() <= budget => {
                Source::Ready(facts)
            }
            Load::Text(text) if expand && !properties && text.len() <= budget => {
                facts::parse_before(&text, self.deadline)
                    .map(|facts| Source::Ready(Arc::new(facts)))
                    .unwrap_or(Source::PresentUnparsed)
            }
            Load::Text(text)
                if inspect
                    && text.len() <= budget
                    && matches!(
                        path.extension().and_then(|ext| ext.to_str()),
                        Some("hocon" | "conf")
                    ) =>
            {
                Source::Inspect(text)
            }
            Load::Text(text) if text.len() <= budget => Source::PresentUnparsed,
            Load::Missing => Source::Missing,
            _ => Source::Unknown,
        };
        self.dependencies.push(path);
        self.sources.push(source.clone());
        Some((self.dependencies.len() as u16, source))
    }

    fn finish(
        mut self,
        facts: &DocumentFacts,
        trace_uncertain: Option<bool>,
        inspect_unused: bool,
    ) -> Option<(References, Vec<String>)> {
        self.index.prepare();
        let mut targets = Vec::new();
        let mut diagnostics = Vec::new();
        let mut uncertain = Vec::new();
        for query in facts.queries() {
            if Instant::now() >= self.deadline {
                return None;
            }
            let parts: Vec<_> = query
                .parts
                .iter()
                .map(|p| path::Segment {
                    name: p.name.clone(),
                    range: widen(&p.range),
                })
                .collect();
            let owner = query
                .owner_at
                .and_then(|at| self.root_fields.get(&at).copied().flatten());
            let start = targets.len();
            let definitely_missing = self.index.collect(
                &parts,
                owner,
                query.optional,
                |i, _| query.parts[i].selectable,
                &mut targets,
                &mut diagnostics,
            )?;
            if trace_uncertain.is_some_and(|also_imported| also_imported || !definitely_missing)
                && targets.len() - start != parts.len()
            {
                let mut proven = targets[start..].iter().peekable();
                for part in &parts {
                    if proven
                        .next_if(|target| target.source() == part.range)
                        .is_none()
                    {
                        uncertain.push(part.name.clone());
                    }
                }
            }
        }
        // Обратному поиску нужны только адреса; инспекция работает один раз в прямом проходе.
        if inspect_unused {
            let previous = diagnostics.len();
            if self.inspect_unused(facts, &mut diagnostics).is_none() {
                // У необязательной инспекции закончился бюджет; доказанные
                // переходы и ошибки основного резолвера это не отменяет.
                diagnostics.truncate(previous);
            } else if previous != diagnostics.len() {
                diagnostics.sort_unstable_by_key(|diagnostic| diagnostic.range.start);
            }
        }
        for target in &mut targets {
            let address = self.addresses.get(target.declaration.start as usize)?;
            target.declaration = address.range.clone();
            target.document = address.document;
        }
        Some(((targets, diagnostics), uncertain))
    }
}

fn include_candidates(local: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let exact = matches!(
        local.extension().and_then(|e| e.to_str()),
        Some("conf" | "hocon" | "json" | "properties")
    );
    (if exact {
        &[""][..]
    } else {
        &[".properties", ".json", ".conf"][..]
    })
    .iter()
    .map(move |suffix| {
        let mut path = local.as_os_str().to_os_string();
        path.push(suffix);
        PathBuf::from(path)
    })
}

fn root_path_ok(root: &Path) -> bool {
    !root.as_os_str().is_empty() && root.components().all(|c| matches!(c, Component::Normal(_)))
}

fn local_path(from: &Path, resource: &Local) -> Option<PathBuf> {
    let (parent, raw) = match resource {
        Local::File(raw) => (Path::new(""), raw),
        Local::Sibling(raw) => (from.parent()?, raw),
        Local::External => return None,
    };
    if raw.is_empty()
        || raw.len() > 4096
        || raw.starts_with(['/', '\\'])
        || raw.contains([':', '\0'])
        || raw.contains('\\') && !std::path::is_separator('\\')
    {
        return None;
    }
    let mut path = parent.to_owned();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(name) if !name.eq_ignore_ascii_case(".msstudio") => path.push(name),
            Component::CurDir => {}
            Component::ParentDir if path.pop() => {}
            _ => return None,
        }
    }
    root_path_ok(&path).then_some(path)
}

#[cfg(test)]
#[path = "resolver/tests.rs"]
mod tests;
