//! Проверка уже построенной ограниченной YAML-модели. Повторный парсинг не нужен.
use std::{ops::Range, time::Instant};

use saphyr::{MarkedYaml, Scalar, YamlData};

use crate::{Constraint, Manifest};

const MAX_VISITS: usize = 65_536;
const MAX_FINDINGS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Integer,
    Number,
    Boolean,
    String,
    OneOf,
    Mapping,
    Sequence,
    OutOfRange,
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
    let [root] = documents else {
        return Some(Vec::new());
    };
    let mut validator = Validator {
        findings: Vec::new(),
        visits: 0,
        deadline,
    };
    for rule in manifest.rules() {
        validator.visit(root, &rule.path, &rule.constraint)?;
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
    findings.sort_unstable_by_key(|finding| finding.range.start);
    findings.dedup();
    (Instant::now() < deadline).then_some(findings)
}

struct Validator {
    findings: Vec<Finding>,
    visits: usize,
    deadline: Instant,
}

impl Validator {
    fn visit(
        &mut self,
        node: &MarkedYaml<'_>,
        path: &[String],
        constraint: &Constraint,
    ) -> Option<()> {
        self.visits += 1;
        if self.visits > MAX_VISITS || Instant::now() >= self.deadline {
            return None;
        }
        let Some((head, tail)) = path.split_first() else {
            if let Some(reason) = violation(&node.data, constraint) {
                if self.findings.len() == MAX_FINDINGS {
                    return None;
                }
                self.findings.push(Finding {
                    range: node.span.start.index()
                        ..node.span.end.index().max(node.span.start.index()),
                    reason,
                });
            }
            return Some(());
        };
        if let YamlData::Mapping(mapping) = &node.data {
            for (key, value) in mapping {
                self.visits += 1;
                if self.visits > MAX_VISITS || Instant::now() >= self.deadline {
                    return None;
                }
                if let YamlData::Value(Scalar::String(key)) = &key.data
                    && (head == "*" || head == key.as_ref())
                {
                    self.visit(value, tail, constraint)?;
                }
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
