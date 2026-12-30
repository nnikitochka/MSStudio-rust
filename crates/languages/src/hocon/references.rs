//! Лексический индекс объявлений, а не вычислитель значений HOCON.
//! Доказательство ограничено текущим текстом, подтверждённым грамматикой.

use std::{collections::BTreeMap, ops::Range, time::Instant};

use super::{HoconDiagnostic, HoconDiagnosticKind, lexer::Token, path};
use crate::syntax::MAX_HIGHLIGHTS;

// Разрешение проекта использует те же правила выбора объявления, что локальный индекс.
#[path = "resolver.rs"]
pub mod resolver;

const MAX_MISSING: usize = 128;

#[derive(Clone, Debug)]
pub struct ReferenceTarget {
    document: u16,
    source: Range<u32>,
    declaration: Range<u32>,
}

impl ReferenceTarget {
    pub(super) fn document(&self) -> u16 {
        self.document
    }

    pub fn source(&self) -> Range<usize> {
        widen(&self.source)
    }

    pub fn declaration(&self) -> Range<usize> {
        widen(&self.declaration)
    }
}

fn widen(range: &Range<u32>) -> Range<usize> {
    range.start as usize..range.end as usize
}

fn narrow(range: Range<usize>) -> Range<u32> {
    range.start as u32..range.end as u32
}

/// Локальный файл, а не место объявления ключа.
#[derive(Debug)]
pub struct IncludeTarget {
    document: u16,
    source: Range<u32>,
}

impl IncludeTarget {
    pub(super) fn document(&self) -> u16 {
        self.document
    }

    pub fn source(&self) -> Range<usize> {
        widen(&self.source)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Shape {
    Object,
    Leaf,
    #[default]
    Opaque,
    Optional,
}

struct Definition {
    range: Range<u32>,
    shape: Shape,
    after_replacement: u32,
    after_opaque: Option<u32>,
}

#[derive(Default)]
struct Node {
    children: BTreeMap<String, usize>,
    definitions: Vec<Definition>,
    includes: Vec<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct Field {
    pub(super) node: usize,
    index: usize,
}

struct Pending {
    tokens: Range<usize>,
    owner: Option<Field>,
    optional: bool,
}

#[derive(Clone)]
pub(super) enum Resource {
    Sibling(Range<usize>),
    File(Range<usize>),
    External,
}

struct Import {
    range: Range<u32>,
    scope: usize,
    required: bool,
    resource: Resource,
}

pub(super) struct Builder {
    imports: Vec<Import>,
    nodes: Vec<Node>,
    pending: Vec<Pending>,
    entries: usize,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            nodes: vec![Node::default()],
            imports: Vec::new(),
            pending: Vec::new(),
            entries: 0,
        }
    }
}

impl Builder {
    pub(super) fn declare(
        &mut self,
        mut parent: usize,
        source: &str,
        tokens: &[Token],
    ) -> Option<Field> {
        let segments = path::segments(source, tokens)?;
        if self.entries.checked_add(segments.len())? > MAX_HIGHLIGHTS {
            return None;
        }
        let last = segments.len() - 1;
        for (index, part) in segments.into_iter().enumerate() {
            let node = self.nodes[parent].children.get(&part.name).copied();
            let node = if let Some(node) = node {
                node
            } else {
                let node = self.nodes.len();
                self.nodes.push(Node::default());
                self.nodes[parent].children.insert(part.name, node);
                node
            };
            let entries = &mut self.nodes[node].definitions;
            let position = entries.len();
            entries.push(Definition {
                range: narrow(part.range),
                shape: if index == last {
                    Shape::Opaque
                } else {
                    Shape::Object
                },
                after_replacement: 0,
                after_opaque: None,
            });
            self.entries += 1;
            if index == last {
                return Some(Field {
                    node,
                    index: position,
                });
            }
            parent = node;
        }
        None
    }

    pub(super) fn shape(&mut self, field: Field, shape: Shape) {
        self.nodes[field.node].definitions[field.index].shape = shape;
    }

    pub(super) fn include(
        &mut self,
        scope: usize,
        range: Range<usize>,
        required: bool,
        resource: Resource,
    ) {
        self.nodes[scope].includes.push(range.start as u32);
        self.imports.push(Import {
            scope,
            range: narrow(range),
            required,
            resource,
        });
    }

    pub(super) fn reference(&mut self, tokens: Range<usize>, owner: Option<Field>, optional: bool) {
        self.pending.push(Pending {
            tokens,
            owner,
            optional,
        });
    }

    pub(super) fn finish(
        mut self,
        source: &str,
        tokens: &[Token],
        deadline: Instant,
    ) -> Option<(Vec<ReferenceTarget>, Vec<HoconDiagnostic>)> {
        self.prepare();
        let mut targets = Vec::new();
        let mut diagnostics = Vec::new();
        for pending in &self.pending {
            if Instant::now() >= deadline {
                return None;
            }
            let Some(path) = path::segments(source, &tokens[pending.tokens.clone()]) else {
                continue;
            };
            self.collect(
                &path,
                pending.owner,
                pending.optional,
                |_, range| !source[range.clone()].contains(['\r', '\n']),
                &mut targets,
                &mut diagnostics,
            )?;
        }
        Some((targets, diagnostics))
    }

    pub(super) fn needs_graph(&self) -> bool {
        !self.imports.is_empty()
            && (!self.pending.is_empty()
                || self.imports.iter().any(|import| {
                    !import.required && !matches!(import.resource, Resource::External)
                }))
    }

    fn prepare(&mut self) {
        for node in &mut self.nodes {
            let mut cutoff = 0;
            let mut opaque = None;
            for definition in &mut node.definitions {
                definition.after_replacement = cutoff;
                definition.after_opaque = opaque;
                match definition.shape {
                    Shape::Leaf => {
                        cutoff = definition.range.start + 1;
                        opaque = None;
                    }
                    Shape::Opaque | Shape::Optional => opaque = Some(definition.range.start),
                    Shape::Object => {}
                }
            }
        }
    }

    fn collect(
        &self,
        path: &[path::Segment],
        owner: Option<Field>,
        optional: bool,
        selectable: impl Fn(usize, &Range<usize>) -> bool,
        targets: &mut Vec<ReferenceTarget>,
        diagnostics: &mut Vec<HoconDiagnostic>,
    ) -> Option<bool> {
        let (resolved, missing) = self.resolve(path, owner);
        if let Some(last) = resolved.last() {
            let anchor = last.selected.range.start;
            for (i, (part, resolved)) in path.iter().zip(&resolved).enumerate() {
                let range = part.range.clone();
                if range.is_empty() || !selectable(i, &range) {
                    continue;
                }
                let declaration = if i + 1 == path.len() {
                    resolved.selected
                } else {
                    // Точный суффикс определяет, к какому объявлению
                    // общего dotted-префикса нужен переход.
                    let end = resolved
                        .visible
                        .partition_point(|item| item.range.start <= anchor);
                    resolved
                        .visible
                        .get(end.saturating_sub(1))
                        .unwrap_or(resolved.selected)
                };
                if targets.len() >= MAX_HIGHLIGHTS {
                    return None;
                }
                targets.push(ReferenceTarget {
                    document: 0,
                    source: narrow(range),
                    declaration: declaration.range.clone(),
                });
            }
        }
        if let Some(index) = missing
            && !optional
            && !conventional_environment_name(path)
            && diagnostics.len() < MAX_MISSING
        {
            diagnostics.push(HoconDiagnostic {
                range: path[index].range.start..path.last()?.range.end,
                kind: HoconDiagnosticKind::UnresolvedReference,
                reason: None,
            });
        }
        Some(missing.is_some())
    }

    /// Перечисляем непосредственных детей доказанного пути. Само наличие
    /// узла не означает видимость: переопределения и include проверяет
    /// тот же resolve, что и при переходе к объявлению.
    fn completion_keys(
        &self,
        parents: Vec<String>,
        owner: Option<Field>,
        deadline: Instant,
    ) -> Option<Vec<String>> {
        let mut scope = 0;
        let mut parts = Vec::with_capacity(parents.len() + 1);
        for name in parents {
            let Some(&next) = self.nodes[scope].children.get(&name) else {
                return Some(Vec::new());
            };
            scope = next;
            parts.push(path::Segment { name, range: 0..0 });
        }
        let mut names = Vec::new();
        for name in self.nodes[scope].children.keys() {
            if Instant::now() >= deadline {
                return None;
            }
            // Не создаём строку lookup из имени больше поддерживаемой
            // границы интерактивного пути (отображение тоже ограничено).
            if name.len() > super::completion::MAX_PATH_BYTES {
                continue;
            }
            parts.push(path::Segment {
                name: name.clone(),
                range: 0..0,
            });
            if self.resolve(&parts, owner).0.len() == parts.len() {
                names.push(name.clone());
            }
            parts.pop();
        }
        Some(names)
    }

    fn resolve<'a>(
        &'a self,
        path: &[path::Segment],
        owner: Option<Field>,
    ) -> (Vec<Resolved<'a>>, Option<usize>) {
        let mut result = Vec::with_capacity(path.len());
        let mut scope = 0;
        let mut since = 0;
        // Видимость прямой самоссылки ограничена сразу для всего пути.
        // Иначе более позднее непрозрачное include скрывало бы доказанный
        // предыдущий ключ ещё до прохода к последнему сегменту.
        let before = owner
            .and_then(|field| {
                let mut prefix = 0;
                for part in path {
                    prefix = *self.nodes[prefix].children.get(&part.name)?;
                    if prefix == field.node {
                        return Some(self.nodes[prefix].definitions[field.index].range.start);
                    }
                }
                None
            })
            .unwrap_or(u32::MAX);
        let mut include = None::<u32>;
        for (index, part) in path.iter().enumerate() {
            let current = &self.nodes[scope];
            let includes = current.includes.partition_point(|offset| *offset < before);
            if let Some(offset) = includes.checked_sub(1).map(|pos| current.includes[pos])
                && offset >= since
            {
                include = Some(include.map_or(offset, |previous| previous.max(offset)));
            }
            let Some(&next) = current.children.get(&part.name) else {
                return (result, include.is_none().then_some(index));
            };
            let node = &self.nodes[next];
            // Ссылка на присваиваемый ключ видит предыдущее объявление,
            // а не себя или более позднее присваивание этого же поля.
            let self_reference = owner.is_some_and(|field| field.node == next);
            let start = node
                .definitions
                .partition_point(|item| item.range.start < since);
            let stop = node
                .definitions
                .partition_point(|item| item.range.start < before);
            let visible = node.definitions.get(start..stop).unwrap_or_default();
            let Some(selected) = visible.last() else {
                return (
                    result,
                    (include.is_none() && !self_reference).then_some(index),
                );
            };
            if include.is_some_and(|offset| selected.range.start < offset)
                || selected.shape == Shape::Optional
            {
                return (result, None);
            }
            result.push(Resolved { selected, visible });
            if index + 1 < path.len() {
                match selected.shape {
                    Shape::Leaf => return (result, include.is_none().then_some(index + 1)),
                    Shape::Opaque | Shape::Optional => return (result, None),
                    Shape::Object => {}
                }
                // Непрозрачное переопределение могло убрать старый
                // дочерний путь, а поздний локальный ключ вновь доказывает его.
                if let Some(offset) = selected.after_opaque.filter(|offset| *offset >= since) {
                    include = Some(include.map_or(offset, |previous| previous.max(offset)));
                }
            }
            let trusted = selected.after_replacement.max(since);
            since = trusted;
            scope = next;
        }
        (result, None)
    }
}

struct Resolved<'a> {
    selected: &'a Definition,
    visible: &'a [Definition],
}

fn conventional_environment_name(path: &[path::Segment]) -> bool {
    let [single] = path else {
        return false;
    };
    let mut bytes = single.name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}
