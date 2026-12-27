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
        // Пустая секция допустима и означает отсутствие переопределений.
        (Constraint::Mapping, YamlData::Mapping(_) | YamlData::Value(Scalar::Null)) => None,
        (Constraint::Mapping, _) => Some(Reason::Mapping),
        (Constraint::Sequence, YamlData::Sequence(_)) => None,
        (Constraint::Sequence, _) => Some(Reason::Sequence),
        (Constraint::Boolean, YamlData::Value(Scalar::Boolean(_))) => None,
        (Constraint::Boolean, _) => Some(Reason::Boolean),
        (Constraint::String, YamlData::Value(Scalar::String(_))) => None,
        (Constraint::String, _) => Some(Reason::String),
        (
            Constraint::OneOf {
                values,
                ignore_case,
            },
            YamlData::Value(Scalar::String(value)),
        ) => (!values.iter().any(|v| {
            v == value.as_ref() || *ignore_case && v.eq_ignore_ascii_case(value.as_ref())
        }))
        .then_some(Reason::OneOf),
        (Constraint::OneOf { .. }, _) => Some(Reason::String),
        (Constraint::Integer { min, max }, YamlData::Value(Scalar::Integer(value))) => {
            (!(min..=max).contains(&value)).then_some(Reason::OutOfRange)
        }
        (Constraint::Integer { .. }, _) => Some(Reason::Integer),
        (Constraint::Number { min, max }, YamlData::Value(Scalar::Integer(value))) => {
            (!(*min..=*max).contains(&(*value as f64))).then_some(Reason::OutOfRange)
        }
        (Constraint::Number { min, max }, YamlData::Value(Scalar::FloatingPoint(value))) => {
            (!(*min..=*max).contains(&value.0)).then_some(Reason::OutOfRange)
        }
        (Constraint::Number { .. }, _) => Some(Reason::Number),
    }
}
