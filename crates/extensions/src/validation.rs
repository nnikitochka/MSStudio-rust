//! Проверка уже построенной ограниченной YAML-модели. Повторный парсинг не нужен.
use std::{ops::Range, sync::Arc, time::Instant};

use saphyr::{MarkedYaml, Scalar, YamlData};

use crate::{Constraint, Manifest, Rule, required};

const MAX_VISITS: usize = 65_536;
const MAX_FINDINGS: usize = 128;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Reason {
    Integer,
    Number,
    Boolean,
    String,
    OneOf,
    Mapping,
    Sequence,
    OutOfRange,
    MissingRequired { path: Arc<str> },
}

impl Reason {
    pub fn required_path(&self) -> Option<&Arc<str>> {
        match self {
            Self::MissingRequired { path } => Some(path),
            _ => None,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Finding {
    pub range: Range<usize>,
    pub reason: Reason,
}

/// None означает, что весь результат не был получен в пределах бюджета.
pub fn validate(
    manifest: &Manifest,
    source: &str,
    documents: &[MarkedYaml<'_>],
    deadline: Instant,
) -> Option<Vec<Finding>> {
    if documents.len() > 1 {
        return Some(Vec::new());
    }
    let mut validator = Validator {
        findings: Vec::new(),
        visits: 0,
        deadline,
        manifest,
        implicit_empty_root_end: documents
            .first()
            .filter(|root| required::empty_root(root, source))
            .map(|_| source.chars().count()),
    };
    if let [root] = documents {
        let mut actual = Vec::new();
        for rule in manifest.rules() {
            actual.clear();
            validator.visit(root, &rule.path, rule, &mut actual, None)?;
        }
    } else {
        // Пустой валидный документ: обязательны только явно требуемые
        // ключи непосредственно в корне, не дети отсутствующих групп.
        let end = source.chars().count();
        for rule in manifest.rules() {
            validator.tick(1)?;
            if rule.required && rule.path.len() == 1 {
                validator.missing(end..end, &[], &rule.path[0])?;
            }
        }
    }
    // Saphyr использует индексы Unicode-символов. Один линейный проход
    // только при наличии ошибок вместо многократного поиска от начала строки.
    let mut findings = validator.findings;
    if findings.is_empty() {
        return Some(findings);
    }
    let mut positions = std::collections::BTreeMap::new();
    for finding in &findings {
        positions.insert(finding.range.start, None);
        positions.insert(finding.range.end, None);
    }
    let mut chars = source
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(source.len()))
        .enumerate();
    for (&index, byte) in &mut positions {
        let (_, offset) = chars.find(|(i, _)| *i == index)?;
        *byte = Some(offset);
    }
    for finding in &mut findings {
        finding.range = positions[&finding.range.start]?..positions[&finding.range.end]?;
    }
    findings.sort_unstable_by(|a, b| {
        (a.range.start, a.range.end, &a.reason).cmp(&(b.range.start, b.range.end, &b.reason))
    });
    findings.dedup();
    (Instant::now() < deadline).then_some(findings)
}

struct Validator<'m> {
    findings: Vec<Finding>,
    visits: usize,
    deadline: Instant,
    manifest: &'m Manifest,
    implicit_empty_root_end: Option<usize>,
}

impl Validator<'_> {
    fn tick(&mut self, count: usize) -> Option<()> {
        self.visits = self.visits.checked_add(count)?;
        (self.visits <= MAX_VISITS && Instant::now() < self.deadline).then_some(())
    }

    fn finding(&mut self, range: Range<usize>, reason: Reason) -> Option<()> {
        // Перекрывающиеся required wildcard/exact правила могут доказать
        // одно и то же отсутствие. Не расходуем бюджет на второй дубль.
        if matches!(&reason, Reason::MissingRequired { .. })
            && self
                .findings
                .iter()
                .any(|old| old.range == range && old.reason == reason)
        {
            return Some(());
        }
        if self.findings.len() == MAX_FINDINGS {
            return None;
        }
        self.findings.push(Finding { range, reason });
        Some(())
    }

    fn missing(&mut self, range: Range<usize>, actual: &[&str], terminal: &str) -> Option<()> {
        self.finding(
            range,
            Reason::MissingRequired {
                path: required::missing_path(actual, terminal),
            },
        )
    }

    fn visit<'a>(
        &mut self,
        node: &'a MarkedYaml<'_>,
        path: &[String],
        rule: &Rule,
        actual: &mut Vec<&'a str>,
        parent_key: Option<Range<usize>>,
    ) -> Option<()> {
        self.tick(1)?;
        let Some((head, tail)) = path.split_first() else {
            if let Some(reason) = violation(&node.data, &rule.constraint) {
                self.finding(required::node_range(node), reason)?;
            }
            return Some(());
        };
        if let YamlData::Mapping(mapping) = &node.data {
            let mut found = false;
            let mut certain = true;
            for (key, value) in mapping {
                self.tick(1)?;
                if let YamlData::Value(Scalar::String(name)) = &key.data {
                    if head == "*" || head == name.as_ref() {
                        found = true;
                        if rule.required {
                            actual.push(name.as_ref());
                        }
                        self.visit(value, tail, rule, actual, Some(required::node_range(key)))?;
                        if rule.required {
                            actual.pop();
                        }
                    }
                } else {
                    // Нестроковые/сложные ключи не угадываем: по такой карте
                    // нельзя давать уверенную диагностику отсутствия.
                    certain = false;
                }
            }
            if tail.is_empty() && rule.required && !found && certain {
                self.missing(
                    parent_key.unwrap_or_else(|| required::root_anchor(node)),
                    actual,
                    head,
                )?;
            }
        } else if tail.is_empty()
            && rule.required
            && matches!(node.data, YamlData::Value(Scalar::Null))
        {
            let anchor = if parent_key.is_none() {
                self.implicit_empty_root_end.map(|end| end..end)
            } else if actual.is_empty() {
                None
            } else {
                self.tick(self.manifest.rules().len())?;
                if required::declared_mapping(self.manifest, actual) {
                    parent_key
                } else {
                    None
                }
            };
            if let Some(anchor) = anchor {
                self.missing(anchor, actual, head)?;
            }
        }
        Some(())
    }
}

fn violation<'a>(data: &YamlData<'a, MarkedYaml<'a>>, constraint: &Constraint) -> Option<Reason> {
    match (constraint, data) {
        (Constraint::Mapping, YamlData::Mapping(_)) => None,
        (Constraint::Sequence, YamlData::Sequence(_)) => None,
        (_, YamlData::Value(scalar)) => scalar_violation(scalar, constraint),
        _ => Some(expected_scalar(constraint)),
    }
}

fn expected_scalar(constraint: &Constraint) -> Reason {
    match constraint {
        Constraint::Mapping => Reason::Mapping,
        Constraint::Sequence => Reason::Sequence,
        Constraint::Boolean => Reason::Boolean,
        Constraint::String | Constraint::OneOf { .. } => Reason::String,
        Constraint::Integer { .. } => Reason::Integer,
        Constraint::Number { .. } => Reason::Number,
    }
}

/// Единая проверка типа/диапазона для YAML и типизированной подсказки.
pub(crate) fn scalar_violation(scalar: &Scalar<'_>, constraint: &Constraint) -> Option<Reason> {
    match (constraint, scalar) {
        // Пустая секция означает отсутствие переопределений.
        (Constraint::Mapping, Scalar::Null) => None,
        (Constraint::Boolean, Scalar::Boolean(_)) => None,
        (Constraint::String, Scalar::String(_)) => None,
        (
            Constraint::OneOf {
                values,
                ignore_case,
            },
            Scalar::String(value),
        ) => (!values.iter().any(|v| {
            v == value.as_ref() || *ignore_case && v.eq_ignore_ascii_case(value.as_ref())
        }))
        .then_some(Reason::OneOf),
        (Constraint::Integer { min, max }, Scalar::Integer(value)) => {
            (!(*min..=*max).contains(value)).then_some(Reason::OutOfRange)
        }
        (Constraint::Number { min, max }, Scalar::Integer(value)) => {
            (!(*min..=*max).contains(&(*value as f64))).then_some(Reason::OutOfRange)
        }
        (Constraint::Number { min, max }, Scalar::FloatingPoint(value)) => {
            (!(*min..=*max).contains(&value.0)).then_some(Reason::OutOfRange)
        }
        _ => Some(expected_scalar(constraint)),
    }
}
