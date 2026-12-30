//! Только идентификаторы и позиции; значения ключей, комментарии и полный текст не сохраняются.
use std::{ops::Range, time::Instant};

use super::super::{Builder, Resource, Shape, narrow, path};
use crate::{
    hocon::{
        grammar,
        lexer::{self, Token},
    },
    syntax::{MAX_HIGHLIGHTS, MAX_SOURCE_BYTES, PHASE_BUDGET},
};
use serde::{Deserialize, Serialize};

pub const FACTS_VERSION: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
#[serde(try_from = "Wire")]
pub struct DocumentFacts(Wire);

#[derive(Debug, Serialize, Deserialize)]
struct Wire {
    bytes: u32,
    proof: ObjectProof,
    names: Vec<Key>,
    events: Vec<Event>,
    queries: Vec<Query>,
}

/// Пустой индекс путей не доказывает пустой объект: корень может быть массивом.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum ObjectProof {
    Unknown,
    Dynamic,
    Static,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Key {
    pub(super) parent: u16,
    pub(super) name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Event {
    Define {
        key: u16,
        range: Range<u32>,
        shape: Shape,
    },
    Include {
        scope: u16,
        range: Range<u32>,
        required: bool,
        resource: Local,
    },
}
impl Event {
    fn offset(&self) -> u32 {
        match self {
            Self::Define { range, .. } => range.start,
            Self::Include { range, .. } => range.start,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Local {
    Sibling(String),
    File(String),
    External,
}

impl Local {
    pub(super) fn decode(source: &str, resource: &Resource) -> Self {
        let decode = |range: &Range<usize>| {
            let raw = &source[range.clone()];
            if raw.len() > 4096 {
                return None;
            }
            if let Some(raw) = raw.strip_prefix("\"\"\"") {
                return raw.strip_suffix("\"\"\"").map(str::to_owned);
            }
            serde_json::from_str::<String>(raw).ok()
        };
        match resource {
            Resource::File(range) => decode(range).map(Self::File),
            Resource::Sibling(range) => decode(range).map(Self::Sibling),
            Resource::External => None,
        }
        .unwrap_or(Self::External)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Query {
    pub(super) parts: Vec<Part>,
    pub(super) owner_at: Option<u32>,
    pub(super) optional: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Part {
    pub(super) name: String,
    pub(super) range: Range<u32>,
    pub(super) selectable: bool,
}

impl DocumentFacts {
    pub fn source_bytes(&self) -> usize {
        self.0.bytes as usize
    }

    /// Приближённый объём удерживаемых коллекций отдельно от длины исходного текста.
    pub fn storage_bytes(&self) -> usize {
        size_of::<Self>()
            + self.0.names.capacity() * size_of::<Key>()
            + self.0.events.capacity() * size_of::<Event>()
            + self.0.queries.capacity() * size_of::<Query>()
            + self
                .names()
                .iter()
                .map(|name| name.name.capacity())
                .sum::<usize>()
            + self
                .queries()
                .iter()
                .map(|q| {
                    q.parts.capacity() * size_of::<Part>()
                        + q.parts.iter().map(|p| p.name.capacity()).sum::<usize>()
                })
                .sum::<usize>()
            + self
                .events()
                .iter()
                .filter_map(|e| match e {
                    Event::Include {
                        resource: Local::Sibling(path) | Local::File(path),
                        ..
                    } => Some(path.capacity()),
                    _ => None,
                })
                .sum::<usize>()
    }

    pub fn declarations(&self) -> impl Iterator<Item = (&str, Range<usize>)> {
        self.events().iter().filter_map(|event| match event {
            Event::Define { key, range, .. } => Some((
                self.names()[usize::from(*key) - 1].name.as_str(),
                super::widen(range),
            )),
            _ => None,
        })
    }

    pub fn reference_names(&self) -> impl Iterator<Item = &str> {
        self.queries()
            .iter()
            .flat_map(|query| query.parts.iter().map(|part| part.name.as_str()))
    }

    pub fn included_paths<'a>(
        &'a self,
        root: &'a std::path::Path,
    ) -> impl Iterator<Item = std::path::PathBuf> + 'a {
        self.events()
            .iter()
            .filter_map(move |event| match event {
                Event::Include { resource, .. } => super::local_path(root, resource),
                _ => None,
            })
            .flat_map(|path| super::include_candidates(&path).collect::<Vec<_>>())
    }

    pub(super) fn inspects_local_include(&self) -> bool {
        self.object_proof() != ObjectProof::Unknown
            && self.events().iter().any(|e| {
                matches!(
                    e,
                    Event::Include {
                        required: false,
                        resource: Local::Sibling(_) | Local::File(_),
                        ..
                    }
                )
            })
    }

    pub(super) fn object_proof(&self) -> ObjectProof {
        self.0.proof
    }

    pub(super) fn names(&self) -> &[Key] {
        &self.0.names
    }

    pub(super) fn events(&self) -> &[Event] {
        &self.0.events
    }

    pub(super) fn queries(&self) -> &[Query] {
        &self.0.queries
    }
}

// Любой сохранённый индекс остаётся внешним вводом; коллекции файла кэша дополнительно
// ограничены размером записи на слое хранения до десериализации.
impl TryFrom<Wire> for DocumentFacts {
    type Error = &'static str;

    fn try_from(data: Wire) -> Result<Self, Self::Error> {
        let path_count = data.names.len();
        let valid_range = |range: &Range<u32>| range.start <= range.end && range.end <= data.bytes;
        let text_bytes = data
            .names
            .iter()
            .map(|key| key.name.len())
            .chain(
                data.queries
                    .iter()
                    .flat_map(|q| q.parts.iter().map(|p| p.name.len())),
            )
            .chain(data.events.iter().filter_map(|event| match event {
                Event::Include {
                    resource: Local::Sibling(path) | Local::File(path),
                    ..
                } => Some(path.len()),
                _ => None,
            }))
            .try_fold(0usize, usize::checked_add);
        let reference_parts = data
            .queries
            .iter()
            .map(|q| q.parts.len())
            .try_fold(0usize, usize::checked_add);
        if text_bytes.is_none_or(|bytes| bytes > data.bytes as usize)
            || reference_parts.is_none_or(|n| n > MAX_HIGHLIGHTS)
        {
            return Err("некорректный объём структурного индекса HOCON");
        }
        if data.bytes as usize > MAX_SOURCE_BYTES
            || path_count > MAX_HIGHLIGHTS
            || data.events.len() > MAX_HIGHLIGHTS
            || data.queries.len() > MAX_HIGHLIGHTS
            || !data.events.is_sorted_by_key(Event::offset)
            || !data
                .names
                .iter()
                .enumerate()
                .all(|(index, key)| key.parent as usize <= index)
            || !data.events.iter().all(|event| match event {
                Event::Define { key, range, .. } => {
                    *key != 0 && *key as usize <= path_count && valid_range(range)
                }
                Event::Include { scope, range, .. } => {
                    *scope as usize <= path_count && !range.is_empty() && valid_range(range)
                }
            })
            || !data.queries.iter().all(|query| {
                !query.parts.is_empty()
                    && query.parts.len() <= path::MAX_SEGMENTS
                    && query.parts.iter().all(|part| valid_range(&part.range))
                    && query.owner_at.is_none_or(|offset| offset <= data.bytes)
            })
        {
            return Err("некорректный структурный индекс HOCON");
        }
        Ok(Self(data))
    }
}

/// Строит факты импортируемого документа даже когда сам он не содержит ни одной подстановки.
pub fn parse_facts(source: &str) -> Option<DocumentFacts> {
    parse_before(source, Instant::now() + PHASE_BUDGET)
}

pub(super) fn parse_before(source: &str, deadline: Instant) -> Option<DocumentFacts> {
    if source.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mut lexical = lexer::scan(source, deadline).ok()?;
    if lexical.error.is_some() {
        return None;
    }
    let parsed = grammar::check_mode(source, &mut lexical.tokens, deadline, None, true).ok()?;
    if parsed.error.is_some() {
        return None;
    }
    from_builder(parsed.references?, source, &lexical.tokens, deadline)
}

pub(super) fn from_builder(
    index: Builder,
    source: &str,
    tokens: &[Token],
    deadline: Instant,
) -> Option<DocumentFacts> {
    if index.entries + index.imports.len() > MAX_HIGHLIGHTS || Instant::now() >= deadline {
        return None;
    }
    use crate::hocon::lexer::Kind;
    let mut dynamic = false;
    let mut includes = 0;
    for token in tokens {
        dynamic |= matches!(token.kind, Kind::Substitution | Kind::Append);
        if token.style == Some(crate::hocon::HoconHighlightKind::Include)
            && &source[token.range()] == "include"
        {
            includes += 1;
        }
    }
    let proof = if tokens
        .iter()
        .find(|t| t.kind != Kind::Newline)
        .is_some_and(|t| t.kind == Kind::OpenArray)
        || includes != index.imports.len()
    {
        ObjectProof::Unknown
    } else if dynamic {
        ObjectProof::Dynamic
    } else {
        ObjectProof::Static
    };
    let mut queries = Vec::new();
    let mut parts = 0;
    for pending in index.pending {
        let Some(segments) = path::segments(source, &tokens[pending.tokens]) else {
            continue;
        };
        parts += segments.len();
        if parts > MAX_HIGHLIGHTS {
            return None;
        }
        queries.push(Query {
            parts: segments
                .into_iter()
                .map(|p| Part {
                    name: p.name,
                    selectable: !source[p.range.clone()].contains(['\n', '\r']),
                    range: narrow(p.range),
                })
                .collect(),
            owner_at: pending
                .owner
                .map(|f| index.nodes[f.node].definitions[f.index].range.start),
            optional: pending.optional,
        });
    }
    let mut names: Vec<_> = (1..index.nodes.len())
        .map(|_| Key {
            parent: 0,
            name: String::new(),
        })
        .collect();
    let mut events = Vec::with_capacity(index.entries + index.imports.len());
    for (node_id, node) in index.nodes.into_iter().enumerate() {
        for (name, child) in node.children {
            names[child - 1] = Key {
                parent: node_id as u16,
                name,
            };
        }
        for def in node.definitions {
            events.push(Event::Define {
                key: node_id as u16,
                range: def.range,
                shape: def.shape,
            });
        }
    }
    for item in index.imports {
        let resource = Local::decode(source, &item.resource);
        events.push(Event::Include {
            scope: item.scope as u16,
            required: item.required,
            range: item.range,
            resource,
        });
    }
    events.sort_unstable_by_key(Event::offset);
    (Instant::now() < deadline).then_some(DocumentFacts(Wire {
        bytes: source.len() as u32,
        proof,
        names,
        events,
        queries,
    }))
}
