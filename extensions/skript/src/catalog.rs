//! Каталог локальных объявлений. Наличие записи не доказывает, что сервер её загрузит.

mod archive;
mod classfile;
mod documentation;

pub use archive::ArchiveReport;
pub use documentation::{
    CatalogDocumentation, DocumentationError, DocumentationPatternSource, DocumentationReport,
    DocumentationSelection, load_documentation_catalog,
};

use std::sync::Arc;

const MAX_CLASS_BYTES: usize = 512 * 1024;
const MAX_INPUT_BYTES: usize = 24 * 1024 * 1024;
const MAX_CLASSES: usize = 8_192;
const MAX_DEFINITIONS: usize = 8_192;
const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_PATTERN_BYTES: usize = 1024;
const MAX_TITLE_BYTES: usize = 128;
const MAX_DOC_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DefinitionKind {
    Event,
    Structure,
    Section,
    Effect,
    Condition,
    Expression,
    Type,
    Function,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Availability {
    /// Константные аргументы найдены прямо перед известным вызовом регистрации.
    /// Условия загрузки класса и окружение сервера не проверяются.
    LiteralRegistration,
    /// Регистрация установлена в закреплённом снимке, не в проверенном
    /// текущем локальном артефакте.
    SnapshotRegistration,
    /// Объявление зависит от ветки, вызывающего кода или внешнего профиля.
    Conditional,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Definition {
    pub kind: DefinitionKind,
    pub pattern: Arc<str>,
    pub title: Arc<str>,
    pub documentation: Arc<str>,
    pub origin: Arc<str>,
    pub availability: Availability,
    pub metadata: Option<Arc<CatalogDocumentation>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogLineDialect {
    LegacyHash,
    QuotedHash,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Catalog {
    definitions: Arc<[Definition]>,
    line_dialect: Option<CatalogLineDialect>,
}

impl Catalog {
    pub fn definitions(&self) -> &[Definition] {
        &self.definitions
    }

    pub fn line_dialect(&self) -> Option<CatalogLineDialect> {
        self.line_dialect
    }
}

#[derive(Clone, Debug)]
pub struct CatalogSource {
    name: Box<str>,
    version: Box<str>,
    display: Arc<str>,
}

impl CatalogSource {
    pub fn new(name: &str, version: &str) -> Option<Self> {
        if !valid_text(name, MAX_TITLE_BYTES)
            || !valid_text(version, MAX_TITLE_BYTES)
            || name.trim().is_empty()
            || version.trim().is_empty()
        {
            return None;
        }
        let name = name.trim();
        let version = version.trim();
        Some(Self {
            name: name.into(),
            version: version.into(),
            display: Arc::from(format!("{name} {version}")),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClassOutcome {
    Inspected { added: usize },
    Skipped,
    BudgetExhausted,
}

/// Общий бюджет на профиль сборки, а не заранее выделенный объём памяти.
#[derive(Default)]
pub struct CatalogBuilder {
    definitions: Vec<Definition>,
    classes: usize,
    input_bytes: usize,
    catalog_bytes: usize,
    archive_io: u64,
    documentation_input_bytes: usize,
    line_dialect: Option<CatalogLineDialect>,
    output_limit_hit: bool,
}

impl CatalogBuilder {
    pub fn is_exhausted(&self) -> bool {
        self.classes >= MAX_CLASSES
            || self.input_bytes >= MAX_INPUT_BYTES
            || self.output_exhausted()
    }

    fn output_exhausted(&self) -> bool {
        self.definitions.len() >= MAX_DEFINITIONS
            || self.catalog_bytes >= MAX_CATALOG_BYTES
            || self.output_limit_hit
    }

    pub fn add_class(&mut self, source: &CatalogSource, bytes: &[u8]) -> ClassOutcome {
        if self.is_exhausted() {
            return ClassOutcome::BudgetExhausted;
        }
        self.classes += 1;
        if bytes.len() > MAX_CLASS_BYTES {
            return ClassOutcome::Skipped;
        }
        self.input_bytes = self.input_bytes.saturating_add(bytes.len());
        if self.input_bytes > MAX_INPUT_BYTES {
            return ClassOutcome::BudgetExhausted;
        }
        let start = self.mark_output();
        if classfile::registrations(bytes, |registration| {
            let classfile::Registration {
                kind,
                patterns,
                title,
                documentation,
                availability,
            } = registration;
            let mut group = DefinitionGroup {
                source,
                kind,
                title: Arc::from(title.as_ref()),
                documentation: Arc::from(documentation.as_ref()),
                availability,
                metadata: None,
                shared_charged: false,
            };
            for pattern in patterns {
                self.store(&mut group, pattern.as_ref());
            }
        })
        .is_none()
        {
            // Отбрасываем класс целиком, если его структура повреждена.
            self.restore_output(start);
            return ClassOutcome::Skipped;
        }
        ClassOutcome::Inspected {
            added: self.definitions.len() - start.0,
        }
    }

    /// Источник и применимость задаёт вызывающая сторона: встроенных
    /// предположений о диапазонах версий или загруженных аддонах нет.
    pub fn add_declaration(
        &mut self,
        source: &CatalogSource,
        kind: DefinitionKind,
        pattern: &str,
        title: &str,
        documentation: &str,
    ) -> bool {
        if !valid_text(title, MAX_TITLE_BYTES) || !valid_documentation(documentation) {
            return false;
        }
        let mut group = DefinitionGroup {
            source,
            kind,
            title: Arc::from(title),
            documentation: Arc::from(documentation),
            availability: Availability::Conditional,
            metadata: None,
            shared_charged: false,
        };
        self.store(&mut group, pattern)
    }

    fn mark_output(&self) -> (usize, usize, bool) {
        (
            self.definitions.len(),
            self.catalog_bytes,
            self.output_limit_hit,
        )
    }

    fn restore_output(&mut self, marker: (usize, usize, bool)) {
        self.definitions.truncate(marker.0);
        self.catalog_bytes = marker.1;
        self.output_limit_hit = marker.2;
    }

    pub fn finish(mut self) -> Catalog {
        self.definitions.sort_unstable_by(|a, b| {
            (
                a.kind,
                &a.pattern,
                &a.origin,
                &a.title,
                a.availability,
                &a.documentation,
            )
                .cmp(&(
                    b.kind,
                    &b.pattern,
                    &b.origin,
                    &b.title,
                    b.availability,
                    &b.documentation,
                ))
        });
        self.definitions.dedup_by(|later, first| {
            if later.kind != first.kind
                || later.pattern != first.pattern
                || later.origin != first.origin
                || later.title != first.title
            {
                return false;
            }
            if let (Some(a), Some(b)) = (&later.metadata, &first.metadata)
                && a != b
            {
                // У одной сигнатуры могут быть разные типы или ограничения.
                // Не подменяем данные одного варианта данными другого.
                return false;
            }
            if later.metadata.is_none()
                && first.metadata.is_none()
                && later.documentation != first.documentation
            {
                return false;
            }
            if first.metadata.is_none() && later.metadata.is_some() {
                first.metadata = later.metadata.clone();
                if !later.documentation.is_empty() {
                    first.documentation = Arc::clone(&later.documentation);
                }
            }
            true
        });
        Catalog {
            definitions: Arc::from(self.definitions),
            line_dialect: self.line_dialect,
        }
    }

    fn store(&mut self, group: &mut DefinitionGroup<'_>, pattern: &str) -> bool {
        let pattern = pattern.trim();
        if pattern.is_empty() || !valid_text(pattern, MAX_PATTERN_BYTES) || self.output_exhausted()
        {
            return false;
        }
        let charge = std::mem::size_of::<Definition>()
            + pattern.len()
            + 2 * std::mem::size_of::<usize>()
            + if group.shared_charged {
                0
            } else {
                group.shared_charge()
            };
        if self.catalog_bytes.saturating_add(charge) > MAX_CATALOG_BYTES {
            self.output_limit_hit = true;
            return false;
        }
        self.catalog_bytes += charge;
        group.shared_charged = true;
        self.definitions.push(Definition {
            kind: group.kind,
            pattern: pattern.into(),
            title: Arc::clone(&group.title),
            documentation: Arc::clone(&group.documentation),
            origin: Arc::clone(&group.source.display),
            availability: group.availability,
            metadata: group.metadata.clone(),
        });
        true
    }
}

struct DefinitionGroup<'a> {
    source: &'a CatalogSource,
    kind: DefinitionKind,
    title: Arc<str>,
    documentation: Arc<str>,
    availability: Availability,
    metadata: Option<Arc<CatalogDocumentation>>,
    shared_charged: bool,
}

impl DefinitionGroup<'_> {
    fn shared_charge(&self) -> usize {
        const ARC_OVERHEAD: usize = 2 * std::mem::size_of::<usize>();
        // Arc-поля выделяются на группу, а не для каждого её паттерна.
        3 * ARC_OVERHEAD
            + self.source.display.len()
            + self.title.len()
            + self.documentation.len()
            + self
                .metadata
                .as_ref()
                .map_or(0, |item| ARC_OVERHEAD + item.memory_charge())
    }
}

fn valid_text(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes && value.chars().all(|c| !c.is_control())
}

fn valid_documentation(value: &str) -> bool {
    value.len() <= MAX_DOC_BYTES
        && value
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t'))
}

#[cfg(test)]
mod tests;
