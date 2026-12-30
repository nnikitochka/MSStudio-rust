//! include добавляет данные в конфигурацию независимо от наличия ссылок.
//! Диагностика требует доказательства, что именно эта директива не внесла данных.
use std::{collections::BTreeMap, time::Instant};

use super::{
    DocumentFacts, Event, Graph, Source,
    facts::{Local, ObjectProof},
    local_path, widen,
};
use crate::{
    hocon::{HoconDiagnostic, HoconDiagnosticKind, HoconDiagnosticReason, references::Shape},
    syntax::DiagnosticReason,
};

impl Graph<'_> {
    pub(super) fn inspect_unused(
        &mut self,
        root: &DocumentFacts,
        diagnostics: &mut Vec<HoconDiagnostic>,
    ) -> Option<()> {
        if !root.inspects_local_include() {
            return Some(());
        }
        for source in &mut self.sources {
            if let Source::Inspect(text) = source {
                *source = super::facts::parse_before(text, self.deadline)
                    .map(|facts| Source::Ready(std::sync::Arc::new(facts)))
                    .unwrap_or(Source::PresentUnparsed);
            }
        }
        let mut includes = Vec::new();
        let mut replacements = BTreeMap::new();
        for event in root.events() {
            if Instant::now() >= self.deadline {
                return None;
            }
            match event {
                Event::Include {
                    scope,
                    range,
                    required,
                    resource,
                } => {
                    // Не догадываемся, что могло прийти из непрочитанного
                    // источника, classpath fallback, цикла или вложенного include.
                    let Some(import) = self.static_source(resource) else {
                        return Some(());
                    };
                    if !required {
                        includes.push((*scope, range, import));
                    }
                }
                Event::Define {
                    key,
                    range,
                    shape: Shape::Leaf,
                } if root.object_proof() == ObjectProof::Static => {
                    let name = &root.names()[usize::from(*key) - 1];
                    replacements.insert((name.parent, name.name.as_str()), range.start);
                }
                _ => {}
            }
        }
        for (scope, range, import) in includes {
            if Instant::now() >= self.deadline {
                return None;
            }
            let reason = if import.names().is_empty() {
                HoconDiagnosticReason::EmptyInclude
            } else if root.object_proof() == ObjectProof::Static
                && import
                    .names()
                    .iter()
                    .filter(|key| key.parent == 0)
                    .all(|key| {
                        replacements
                            .get(&(scope, key.name.as_str()))
                            .is_some_and(|&at| at >= range.end)
                    })
            {
                HoconDiagnosticReason::OverriddenInclude
            } else {
                continue;
            };
            diagnostics.push(HoconDiagnostic {
                kind: HoconDiagnosticKind::UnusedInclude,
                range: widen(range),
                reason: Some(DiagnosticReason::Hocon(reason)),
            });
        }
        Some(())
    }

    fn static_source(&self, resource: &Local) -> Option<&DocumentFacts> {
        let path = local_path(self.root, resource)?;
        // В Lightbend .hocon может быть базовым именем для .hocon.conf,
        // .hocon.json и .hocon.properties, а не точным путём.
        if path.extension()?.to_str()? != "conf" {
            return None;
        }
        let index = self.dependencies.iter().position(|dep| dep == &path)?;
        let Source::Ready(facts) = &self.sources[index] else {
            return None;
        };
        (facts.object_proof() == ObjectProof::Static
            && !facts
                .events()
                .iter()
                .any(|e| matches!(e, Event::Include { .. })))
        .then_some(facts)
    }
}
