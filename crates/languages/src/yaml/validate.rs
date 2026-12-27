//! Строгая фаза проверяет события Saphyr и не передаёт модель в UI.

use std::collections::HashMap;
use std::time::Instant;

use saphyr::{LoadableYamlNode, MarkedYaml, Yaml, YamlLoader};
use saphyr_parser::{Event, Marker, Parser, ScanError, SpannedEventReceiver};

use super::{YamlDiagnostic, YamlDiagnosticKind, YamlDiagnosticReason};
use crate::syntax::DiagnosticReason;

const MAX_EVENTS: usize = 65_536;
const MAX_DEPTH: usize = 64;
const MAX_ALIAS_NODES: usize = 16_384;
const MAX_CONSTRUCTION_COST: usize = 8 * 1024 * 1024;
// Вес учитывает и строковые данные, и накладные расходы узла/элемента map.
const NODE_COST: usize = 128;

pub(super) fn validate(source: &str, deadline: Instant) -> Option<YamlDiagnostic> {
    load::<Yaml, false>(source, deadline).err()
}

pub(super) fn validate_extension(
    source: &str,
    deadline: Instant,
    manifest: &msstudio_extensions::Manifest,
) -> Vec<YamlDiagnostic> {
    match load::<MarkedYaml, true>(source, deadline) {
        Err(diagnostic) => vec![diagnostic],
        Ok(None) => vec![super::global_diagnostic(
            YamlDiagnosticKind::ExtensionPartial,
        )],
        Ok(Some(documents)) if documents.len() > 1 => vec![super::global_diagnostic(
            YamlDiagnosticKind::ExtensionPartial,
        )],
        Ok(Some(documents)) => {
            match msstudio_extensions::validate(manifest, source, &documents, deadline) {
                Some(findings) => findings
                    .into_iter()
                    .map(|finding| YamlDiagnostic {
                        range: finding.range,
                        kind: YamlDiagnosticKind::Extension,
                        reason: Some(DiagnosticReason::Extension(finding.reason)),
                    })
                    .collect(),
                None => vec![super::global_diagnostic(YamlDiagnosticKind::ResourceLimit)],
            }
        }
    }
}

fn load<'a, N: LoadableYamlNode<'a>, const SCHEMA: bool>(
    source: &'a str,
    deadline: Instant,
) -> Result<Option<Vec<N>>, YamlDiagnostic> {
    if let Some(offset) = source.find('\0') {
        return Err(YamlDiagnostic {
            range: offset..offset + 1,
            kind: YamlDiagnosticKind::Syntax,
            reason: Some(DiagnosticReason::Yaml(YamlDiagnosticReason::NullCharacter)),
        });
    }

    let mut loader = YamlLoader::<N>::default();
    let mut schema_supported = true;
    loader.alias_limit(MAX_ALIAS_NODES);
    let mut budget = ConstructionBudget::default();
    for (index, event) in Parser::new_from_str(source).enumerate() {
        let (event, span) = match event {
            Ok(event) => event,
            Err(error) => return Err(scan_diagnostic(source, &error)),
        };
        // Итератор Saphyr сохраняет ID старых якорей между документами;
        // в YAML ссылка может указывать только на якорь текущего документа.
        if let Event::Alias(anchor) = &event
            && !budget.anchors.contains_key(anchor)
            && !budget.collections.iter().any(|(id, _)| id == anchor)
        {
            return Err(diagnostic(
                source,
                span.start,
                YamlDiagnosticKind::UnknownAlias,
            ));
        }
        if index == MAX_EVENTS || Instant::now() >= deadline || !budget.accept(&event) {
            return Err(diagnostic(
                source,
                span.start,
                YamlDiagnosticKind::ResourceLimit,
            ));
        }
        // Алиасы могут указывать на другой участок источника; явные теги
        // требуют отдельной семантики. Не публикуем догадки о типах.
        if SCHEMA
            && matches!(
                &event,
                Event::Alias(_)
                    | Event::Scalar(_, _, _, Some(_))
                    | Event::MappingStart(_, Some(_))
                    | Event::SequenceStart(_, Some(_))
            )
        {
            schema_supported = false;
        }
        if let Event::Scalar(_, _, _, tag) = &event {
            // Явные теги считаются частью представления. Не используем
            // преобразование Saphyr в Rust-типы как проверку схемы YAML.
            loader.early_parse(tag.is_none());
        }
        loader.on_event(event, span);
        if let Some(error) = loader.error() {
            return Err(scan_diagnostic(source, error));
        }
    }
    Ok(schema_supported.then(|| loader.into_documents()))
}

fn scan_diagnostic(source: &str, error: &ScanError) -> YamlDiagnostic {
    // Saphyr выражает все ошибки через ScanError, без отдельных вариантов.
    let kind = match error.info() {
        "duplicated key in mapping" => YamlDiagnosticKind::DuplicateKey,
        "while parsing node, found unknown anchor" => YamlDiagnosticKind::UnknownAlias,
        "alias expansion exceeded the maximum node budget (possible billion-laughs attack)" => {
            YamlDiagnosticKind::ResourceLimit
        }
        _ => YamlDiagnosticKind::Syntax,
    };
    let mut diagnostic = diagnostic(source, *error.marker(), kind);
    if kind == YamlDiagnosticKind::Syntax {
        diagnostic.reason =
            YamlDiagnosticReason::from_scan_info(error.info()).map(DiagnosticReason::Yaml);
    }
    diagnostic
}

fn diagnostic(source: &str, marker: Marker, kind: YamlDiagnosticKind) -> YamlDiagnostic {
    // Saphyr использует индекс Unicode-символа, а не индекс байта.
    let offset = source
        .char_indices()
        .nth(marker.index())
        .map_or(source.len(), |(offset, _)| offset);
    let end = offset + source[offset..].chars().next().map_or(0, char::len_utf8);
    YamlDiagnostic {
        range: offset..end,
        kind,
        reason: None,
    }
}

#[derive(Clone, Copy)]
struct Shape {
    cost: usize,
    depth: usize,
}

impl Shape {
    fn new(payload_bytes: usize) -> Self {
        Self {
            cost: NODE_COST.saturating_add(payload_bytes),
            depth: 1,
        }
    }
}

/// До передачи события загрузчику оцениваем стоимость создания полного узла.
/// Считаем ключи, большие скаляры и копии якорей, не разворачивая ссылки сами.
#[derive(Default)]
struct ConstructionBudget {
    used: usize,
    collections: Vec<(usize, Shape)>,
    anchors: HashMap<usize, Shape>,
}

impl ConstructionBudget {
    fn accept(&mut self, event: &Event<'_>) -> bool {
        match event {
            Event::DocumentStart(_) => {
                self.anchors.clear();
                true
            }
            Event::MappingStart(anchor, tag) | Event::SequenceStart(anchor, tag) => {
                let tag_bytes = tag
                    .as_ref()
                    .map_or(0, |tag| tag.handle.len() + tag.suffix.len());
                let shape = Shape::new(tag_bytes);
                if self.collections.len() == MAX_DEPTH || !self.charge(shape.cost) {
                    return false;
                }
                self.collections.push((*anchor, shape));
                true
            }
            Event::MappingEnd | Event::SequenceEnd => {
                let Some((anchor, shape)) = self.collections.pop() else {
                    return false;
                };
                self.complete(anchor, shape)
            }
            Event::Scalar(value, _, anchor, tag) => {
                let tag_bytes = tag
                    .as_ref()
                    .map_or(0, |tag| tag.handle.len() + tag.suffix.len());
                let shape = Shape::new(value.len().saturating_add(tag_bytes));
                self.charge(shape.cost) && self.complete(*anchor, shape)
            }
            Event::Alias(anchor) => {
                // На этапе событий self-reference существует, но без
                // построения циклической модели его нельзя раскрыть.
                let Some(shape) = self.anchors.get(anchor).copied() else {
                    return false;
                };
                self.charge(shape.cost) && self.complete(0, shape)
            }
            _ => true,
        }
    }

    fn charge(&mut self, cost: usize) -> bool {
        self.used = self.used.saturating_add(cost);
        self.used <= MAX_CONSTRUCTION_COST
    }

    fn complete(&mut self, anchor: usize, shape: Shape) -> bool {
        if self.collections.len() + shape.depth > MAX_DEPTH {
            return false;
        }
        if anchor != 0 {
            if !self.charge(shape.cost) {
                return false;
            }
            self.anchors.insert(anchor, shape);
        }
        if let Some((_, parent)) = self.collections.last_mut() {
            parent.cost = parent.cost.saturating_add(shape.cost);
            parent.depth = parent.depth.max(shape.depth + 1);
        }
        true
    }
}
