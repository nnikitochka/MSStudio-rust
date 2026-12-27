//! Типы выводятся только там, где их можно доказать. Незнакомые числовые
//! и массивные значения получают явный выбор, а не неявное приведение.
use super::parse::{JsonId, Tree, Value};
use super::{
    MAX_TYPE_ISSUES, NbtChoices, NbtDocument, NbtJsonAnalysis, NbtJsonError, NbtJsonHint, NbtType,
    NbtTypeIssue, NodeId, TagKind, nonfinite, revision,
};
use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Clone, Copy)]
pub(super) struct Resolved {
    pub ty: NbtType,
    pub origin: Option<NodeId>,
}
pub(super) struct Plan {
    pub analysis: NbtJsonAnalysis,
    pub nodes: Vec<Option<Resolved>>,
}

pub(super) fn resolve(
    doc: &NbtDocument,
    text: &str,
    tree: &Tree,
    choices: Option<&NbtChoices>,
) -> Result<Plan, NbtJsonError> {
    let rev = revision(doc, text);
    let mut selected = HashMap::new();
    if let Some(choices) = choices {
        if choices.revision != rev || choices.selections.len() > tree.nodes.len() {
            return Err(NbtJsonError::StaleChoices);
        }
        for choice in &choices.selections {
            if selected.insert(choice.at, choice.ty).is_some() {
                return Err(NbtJsonError::StaleChoices);
            }
        }
    }
    let mut r = Resolver {
        doc,
        text,
        tree,
        selected,
        used: HashSet::new(),
        old_fingerprints: OnceCell::new(),
        new_fingerprints: OnceCell::new(),
        plan: Plan {
            analysis: NbtJsonAnalysis {
                revision: rev,
                hints: Vec::new(),
                unresolved: Vec::new(),
                limited: false,
            },
            nodes: vec![None; tree.nodes.len()],
        },
    };
    r.node(0, Some(doc.root()), Some(TagKind::Compound), false)?;
    if r.used.len() != r.selected.len() {
        return Err(NbtJsonError::StaleChoices);
    }
    Ok(r.plan)
}
struct Resolver<'a> {
    doc: &'a NbtDocument,
    text: &'a str,
    tree: &'a Tree,
    selected: HashMap<usize, NbtType>,
    used: HashSet<usize>,
    old_fingerprints: OnceCell<Vec<u64>>,
    new_fingerprints: OnceCell<Vec<u64>>,
    plan: Plan,
}
impl Resolver<'_> {
    fn node(
        &mut self,
        id: JsonId,
        original: Option<NodeId>,
        required: Option<TagKind>,
        ambiguous: bool,
    ) -> Result<(), NbtJsonError> {
        let node = &self.tree.nodes[id];
        let at = node.range.start;
        if node.name.as_ref().is_some_and(|name| !valid_mutf(name)) {
            return Err(NbtJsonError::Unsupported(at));
        }
        let prior = original.map(|id| NbtType::original(self.doc, id));
        let explicit = self.selected.get(&at).copied();
        if explicit.is_some() {
            self.used.insert(at);
        }
        let inferred = if let Some(kind) = required {
            // Тип однородного списка доказывает тип элемента, но не
            // внутренний тип вложенного List. Не переосмысляем неизвестный
            // NaN из неоднозначно перемещённой позиции без явного выбора.
            (kind != TagKind::List
                && !(ambiguous
                    && original.is_none()
                    && matches!(kind, TagKind::Float | TagKind::Double)
                    && matches!(node.value, Value::String(_))))
            .then_some(NbtType::simple(kind))
        } else if !ambiguous {
            match node.value {
                Value::Object => Some(NbtType::simple(TagKind::Compound)),
                Value::String(_) => Some(NbtType::simple(TagKind::String)),
                _ => None,
            }
        } else if matches!(node.value, Value::Object) {
            Some(NbtType::simple(TagKind::Compound))
        } else if matches!(&node.value,Value::String(value) if !nonfinite(value)) {
            Some(NbtType::simple(TagKind::String))
        } else {
            None
        };
        // В неоднозначной позиции видимое "NaN" не восстанавливает
        // конкретный IEEE payload. Даже выбор Float/Double здесь не
        // является согласием на нормализацию скрытых битов.
        let ambiguous_nonfinite = ambiguous
            && original.is_none()
            && matches!(&node.value,Value::String(value) if nonfinite(value));
        let chosen = explicit.or(prior).or(inferred).filter(|ty| {
            !ambiguous_nonfinite
                && required.is_none_or(|kind| ty.kind == kind)
                && fits(self.text, self.tree, id, *ty)
        });
        let origin = original.filter(|_| chosen == prior);
        self.plan.analysis.hints.push(NbtJsonHint {
            range: node.range.clone(),
            ty: chosen,
            origin,
        });
        let Some(ty) = chosen else {
            let options = if ambiguous_nonfinite {
                Vec::new()
            } else {
                options(self.text, self.tree, id, required)
            };
            if self.plan.analysis.unresolved.len() < MAX_TYPE_ISSUES {
                self.plan.analysis.unresolved.push(NbtTypeIssue {
                    range: node.range.clone(),
                    options,
                });
            } else {
                self.plan.analysis.limited = true;
            }
            return Ok(());
        };
        self.plan.nodes[id] = Some(Resolved { ty, origin });
        match ty.kind {
            TagKind::Compound => {
                let children = self.object_children(id, origin, ambiguous);
                for (child, source, uncertain) in children {
                    self.node(child, source, None, uncertain)?;
                }
            }
            TagKind::List => {
                let element = ty.list_element.expect("validated list type");
                let children = self.list_children(id, origin, ambiguous);
                for (child, source, uncertain) in children {
                    self.node(child, source, Some(element), uncertain)?;
                }
            }
            kind if kind.is_array() => {
                for child in self.tree.children(id) {
                    self.plan.analysis.hints.push(NbtJsonHint {
                        range: self.tree.nodes[child].range.clone(),
                        ty: Some(NbtType::simple(element_kind(kind))),
                        origin: None,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn object_children(
        &self,
        id: JsonId,
        origin: Option<NodeId>,
        ambiguous: bool,
    ) -> Vec<(JsonId, Option<NodeId>, bool)> {
        let children: Vec<_> = self.tree.children(id).collect();
        let Some(source) = origin.filter(|id| {
            self.doc
                .node(*id)
                .is_some_and(|n| n.kind == TagKind::Compound)
        }) else {
            return children
                .into_iter()
                .map(|id| (id, None, ambiguous))
                .collect();
        };
        let mut old: HashMap<String, Vec<NodeId>> = HashMap::new();
        for child in self.doc.children(source) {
            old.entry(self.doc.name(child).expect("named child").into_owned())
                .or_default()
                .push(child);
        }
        let mut new: HashMap<&str, Vec<JsonId>> = HashMap::new();
        for &child in &children {
            new.entry(
                self.tree.nodes[child]
                    .name
                    .as_deref()
                    .expect("named property"),
            )
            .or_default()
            .push(child);
        }
        let mut pairs = HashMap::new();
        for (name, group) in new {
            let prior = old.get(name).map(Vec::as_slice).unwrap_or_default();
            let matched = self.match_group(&group, prior, true);
            let uncertain = matched.len() < prior.len();
            for id in group {
                let source = matched.get(&id).copied();
                pairs.insert(id, (source, source.is_none() && uncertain));
            }
        }
        // Переименование ключа не является удалением типа. Между уже
        // сопоставленными группами остаются только кандидаты на переименование
        // или добавление/удаление. Наследуем исходник лишь при взаимно
        // единственном эквивалентном значении, никогда по позиции ключа.
        let remaining_new: Vec<_> = children
            .iter()
            .copied()
            .filter(|id| pairs[id].0.is_none())
            .collect();
        if !remaining_new.is_empty() {
            let used: HashSet<_> = pairs.values().filter_map(|(source, _)| *source).collect();
            let remaining_old: Vec<_> = self
                .doc
                .children(source)
                .filter(|id| !used.contains(id))
                .collect();
            let renamed = self.match_group(&remaining_new, &remaining_old, false);
            let uncertain_rename = renamed.len() < remaining_old.len();
            for id in remaining_new {
                let pair = pairs.get_mut(&id).expect("registered JSON property");
                if let Some(&source) = renamed.get(&id) {
                    *pair = (Some(source), false);
                } else {
                    // В частности, строка "NaN" могла быть Float/Double в
                    // удалённом ключе или поддереве. Не превращаем такой
                    // потенциальный перенос в String без доказательства.
                    pair.1 |= uncertain_rename;
                }
            }
        }
        children
            .into_iter()
            .map(|id| {
                let (source, uncertain) = pairs[&id];
                (id, source, uncertain)
            })
            .collect()
    }

    fn list_children(
        &self,
        id: JsonId,
        origin: Option<NodeId>,
        ambiguous: bool,
    ) -> Vec<(JsonId, Option<NodeId>, bool)> {
        let children: Vec<_> = self.tree.children(id).collect();
        let Some(source) =
            origin.filter(|id| self.doc.node(*id).is_some_and(|n| n.kind == TagKind::List))
        else {
            return children
                .into_iter()
                .map(|id| (id, None, ambiguous))
                .collect();
        };
        let old: Vec<_> = self.doc.children(source).collect();
        let matched = self.match_group(&children, &old, true);
        let uncertain = matched.len() < old.len();
        children
            .into_iter()
            .map(|id| {
                let source = matched.get(&id).copied();
                (id, source, source.is_none() && uncertain)
            })
            .collect()
    }

    /// Уникальное эквивалентное видимое значение узнаётся даже при вставке,
    /// удалении и перестановке соседей. Хэш лишь сужает поиск; совпадение
    /// обязательно подтверждается сравнением, коллизия не даёт происхождение.
    fn match_group(
        &self,
        new: &[JsonId],
        old: &[NodeId],
        positional: bool,
    ) -> HashMap<JsonId, NodeId> {
        // Один существующий ключ или позиция списка остаётся однозначной
        // даже после правки: не вычисляем отпечаток всего документа.
        if positional && new.len() == 1 && old.len() == 1 {
            return HashMap::from([(new[0], old[0])]);
        }
        if positional
            && new.len() == old.len()
            && new
                .iter()
                .zip(old)
                .all(|(&n, &o)| equivalent(self.doc, self.text, self.tree, n, o))
        {
            return new.iter().copied().zip(old.iter().copied()).collect();
        }
        if new.is_empty() || old.is_empty() {
            return HashMap::new();
        }
        let before = self
            .old_fingerprints
            .get_or_init(|| old_fingerprints(self.doc));
        let after = self
            .new_fingerprints
            .get_or_init(|| new_fingerprints(self.text, self.tree));
        let mut prior: HashMap<u64, Vec<(usize, NodeId)>> = HashMap::new();
        let mut current: HashMap<u64, Vec<(usize, JsonId)>> = HashMap::new();
        for (position, &id) in old.iter().enumerate() {
            prior
                .entry(before[id as usize])
                .or_default()
                .push((position, id));
        }
        for (position, &id) in new.iter().enumerate() {
            current.entry(after[id]).or_default().push((position, id));
        }
        let mut matched = HashMap::new();
        let mut used = HashSet::new();
        for (fingerprint, group) in current {
            let Some(previous) = prior.get(&fingerprint) else {
                continue;
            };
            // Несколько неразличимых значений безопасно оставить только
            // в неизменённых позициях группы той же длины.
            let unique = group.len() == 1 && previous.len() == 1;
            let stable = positional
                && new.len() == old.len()
                && group.len() == previous.len()
                && group.iter().zip(previous).all(|((n, _), (o, _))| n == o);
            if (unique || stable)
                && group
                    .iter()
                    .zip(previous)
                    .all(|((_, n), (_, o))| equivalent(self.doc, self.text, self.tree, *n, *o))
            {
                for ((_, n), (_, o)) in group.into_iter().zip(previous) {
                    matched.insert(n, *o);
                    used.insert(*o);
                }
            }
        }
        // В группе той же длины только одна оставшаяся пара может быть
        // отредактированным существующим значением без выбора вслепую.
        if positional
            && new.len() == old.len()
            && matched.len() + 1 == new.len()
            && let (Some(n), Some(o)) = (
                new.iter().find(|id| !matched.contains_key(id)),
                old.iter().find(|id| !used.contains(id)),
            )
        {
            matched.insert(*n, *o);
        }
        matched
    }
}

fn scalar_hash(marker: u8, value: &str) -> u64 {
    let mut h = DefaultHasher::new();
    marker.hash(&mut h);
    value.hash(&mut h);
    h.finish()
}
fn old_fingerprints(doc: &NbtDocument) -> Vec<u64> {
    let mut result = vec![0; doc.node_count()];
    for id in (0..doc.node_count()).rev() {
        let node = doc.node(id as NodeId).expect("validated tag");
        let mut h = DefaultHasher::new();
        let value = match node.kind {
            TagKind::Compound => {
                b'o'.hash(&mut h);
                (node.child_count as usize).hash(&mut h);
                for child in doc.children(id as NodeId) {
                    doc.name(child).expect("named child").as_ref().hash(&mut h);
                    result[child as usize].hash(&mut h);
                }
                h.finish()
            }
            TagKind::List => {
                b'a'.hash(&mut h);
                (node.child_count as usize).hash(&mut h);
                for child in doc.children(id as NodeId) {
                    result[child as usize].hash(&mut h);
                }
                h.finish()
            }
            kind if kind.is_array() => {
                b'a'.hash(&mut h);
                (node.child_count as usize).hash(&mut h);
                for index in 0..node.child_count {
                    scalar_hash(
                        b'n',
                        &doc.array_value(id as NodeId, index)
                            .expect("validated array")
                            .to_string(),
                    )
                    .hash(&mut h);
                }
                h.finish()
            }
            _ => {
                let value = doc.value(id as NodeId).expect("scalar");
                scalar_hash(
                    if node.kind == TagKind::String || nonfinite(&value) {
                        b's'
                    } else {
                        b'n'
                    },
                    &value,
                )
            }
        };
        result[id] = value;
    }
    result
}
fn new_fingerprints(text: &str, tree: &Tree) -> Vec<u64> {
    let mut result = vec![0; tree.nodes.len()];
    for id in (0..tree.nodes.len()).rev() {
        let node = &tree.nodes[id];
        let mut h = DefaultHasher::new();
        let value = match &node.value {
            Value::Object | Value::Array => {
                let object = matches!(node.value, Value::Object);
                (if object { b'o' } else { b'a' }).hash(&mut h);
                node.count.hash(&mut h);
                for child in tree.children(id) {
                    if object {
                        tree.nodes[child]
                            .name
                            .as_deref()
                            .expect("named property")
                            .hash(&mut h);
                    }
                    result[child].hash(&mut h);
                }
                h.finish()
            }
            Value::String(value) => scalar_hash(b's', value),
            Value::Number => scalar_hash(b'n', &text[node.range.clone()]),
        };
        result[id] = value;
    }
    result
}

/// Строгий MUTF-8 имеет длину u16; проверяем до кодирования большой строки.
pub(super) fn valid_mutf(value: &str) -> bool {
    value.len() <= u16::MAX as usize && simd_cesu8::mutf8::encode(value).len() <= u16::MAX as usize
}
const NUMERIC: [TagKind; 6] = [
    TagKind::Byte,
    TagKind::Short,
    TagKind::Int,
    TagKind::Long,
    TagKind::Float,
    TagKind::Double,
];
const ARRAYS: [TagKind; 3] = [TagKind::ByteArray, TagKind::IntArray, TagKind::LongArray];
const LIST_TYPES: [TagKind; 12] = [
    TagKind::Byte,
    TagKind::Short,
    TagKind::Int,
    TagKind::Long,
    TagKind::Float,
    TagKind::Double,
    TagKind::ByteArray,
    TagKind::String,
    TagKind::List,
    TagKind::Compound,
    TagKind::IntArray,
    TagKind::LongArray,
];
fn numeric_value(text: &str, tree: &Tree, id: JsonId, kind: TagKind) -> bool {
    let node = &tree.nodes[id];
    if let Value::String(value) = &node.value {
        return matches!(kind, TagKind::Float | TagKind::Double) && nonfinite(value);
    }
    if !matches!(node.value, Value::Number) {
        return false;
    }
    let raw = &text[node.range.clone()];
    match kind {
        TagKind::Byte => raw.parse::<i8>().is_ok(),
        TagKind::Short => raw.parse::<i16>().is_ok(),
        TagKind::Int => raw.parse::<i32>().is_ok(),
        TagKind::Long => raw.parse::<i64>().is_ok(),
        TagKind::Float => raw
            .parse::<f32>()
            .is_ok_and(|v| v.is_finite() && (v != 0.0 || !nonzero_significand(raw))),
        TagKind::Double => raw
            .parse::<f64>()
            .is_ok_and(|v| v.is_finite() && (v != 0.0 || !nonzero_significand(raw))),
        _ => false,
    }
}
fn nonzero_significand(raw: &str) -> bool {
    raw.bytes()
        .take_while(|&b| b != b'e' && b != b'E')
        .any(|b| matches!(b, b'1'..=b'9'))
}
pub(super) fn element_kind(array: TagKind) -> TagKind {
    match array {
        TagKind::ByteArray => TagKind::Byte,
        TagKind::IntArray => TagKind::Int,
        TagKind::LongArray => TagKind::Long,
        _ => unreachable!(),
    }
}
fn potential(text: &str, tree: &Tree, id: JsonId, kind: TagKind) -> bool {
    let node = &tree.nodes[id];
    match kind {
        TagKind::End => false,
        TagKind::Compound => matches!(node.value, Value::Object),
        TagKind::String => matches!(&node.value,Value::String(s) if valid_mutf(s)),
        TagKind::List => matches!(node.value, Value::Array),
        kind if kind.is_array() => {
            matches!(node.value, Value::Array)
                && tree
                    .children(id)
                    .all(|child| numeric_value(text, tree, child, element_kind(kind)))
        }
        kind => numeric_value(text, tree, id, kind),
    }
}
fn fits(text: &str, tree: &Tree, id: JsonId, ty: NbtType) -> bool {
    if ty.kind == TagKind::List {
        let Some(kind) = ty.list_element else {
            return false;
        };
        matches!(tree.nodes[id].value, Value::Array)
            && (if kind == TagKind::End {
                tree.nodes[id].count == 0
            } else {
                tree.children(id)
                    .all(|child| potential(text, tree, child, kind))
            })
    } else {
        ty.list_element.is_none() && potential(text, tree, id, ty.kind)
    }
}
fn options(text: &str, tree: &Tree, id: JsonId, required: Option<TagKind>) -> Vec<NbtType> {
    let mut candidates = Vec::new();
    match tree.nodes[id].value {
        Value::Object => candidates.push(NbtType::simple(TagKind::Compound)),
        Value::String(_) => candidates.extend(
            [TagKind::String, TagKind::Float, TagKind::Double]
                .into_iter()
                .map(NbtType::simple),
        ),
        Value::Number => candidates.extend(NUMERIC.into_iter().map(NbtType::simple)),
        Value::Array => {
            candidates.extend(ARRAYS.into_iter().map(NbtType::simple));
            candidates.extend(
                LIST_TYPES
                    .into_iter()
                    .chain([TagKind::End])
                    .map(NbtType::list),
            );
        }
    }
    candidates
        .retain(|ty| required.is_none_or(|kind| ty.kind == kind) && fits(text, tree, id, *ty));
    candidates
}

/// Сравнение точного видимого значения: не округляет числа и не использует
/// таблицу JSON-ключей, поэтому пригодно для доказательства происхождения.
pub(super) fn equivalent(
    doc: &NbtDocument,
    text: &str,
    tree: &Tree,
    new: JsonId,
    old: NodeId,
) -> bool {
    let a = &tree.nodes[new];
    let b = doc.node(old).expect("validated tag");
    match b.kind {
        TagKind::Compound => {
            matches!(a.value, Value::Object)
                && a.count == b.child_count as usize
                && tree.children(new).zip(doc.children(old)).all(|(n, o)| {
                    let name = doc.name(o);
                    tree.nodes[n].name.as_deref() == name.as_deref()
                        && equivalent(doc, text, tree, n, o)
                })
        }
        TagKind::List => {
            matches!(a.value, Value::Array)
                && a.count == b.child_count as usize
                && tree
                    .children(new)
                    .zip(doc.children(old))
                    .all(|(n, o)| equivalent(doc, text, tree, n, o))
        }
        kind if kind.is_array() => {
            matches!(a.value, Value::Array)
                && a.count == b.child_count as usize
                && tree.children(new).enumerate().all(|(i, n)| {
                    matches!(tree.nodes[n].value, Value::Number)
                        && text[tree.nodes[n].range.clone()].parse::<i64>().ok()
                            == doc.array_value(old, i as u32)
                })
        }
        _ => {
            let Some(value) = doc.value(old) else {
                return false;
            };
            match &a.value {
                Value::String(s) if b.kind == TagKind::String || nonfinite(&value) => {
                    value.as_ref() == s
                }
                Value::Number if b.kind != TagKind::String => {
                    value.as_ref() == &text[a.range.clone()]
                }
                _ => false,
            }
        }
    }
}
