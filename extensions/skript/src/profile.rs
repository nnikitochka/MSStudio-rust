use std::sync::{Arc, OnceLock};

use crate::{Catalog, CatalogLineDialect, pattern::PatternIndex};

const MAX_ADDONS: usize = 512;
const MAX_IDENTITY_BYTES: usize = 256;

/// Граница двух подтверждённых семейств Node.splitLine.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum LineDialect {
    Legacy,
    QuotedHash,
    #[default]
    Unknown,
}
/// Снимок версий и статически подтверждённых регистраций одной сборки.
/// Даже известная версия не гарантирует полный набор runtime-регистраций.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    version: Option<Arc<str>>,
    addons: Arc<[(String, String)]>,
    catalog: Catalog,
    patterns: Arc<OnceLock<PatternIndex>>,
}

impl Profile {
    pub fn from_installed(
        version: &str,
        addons: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let mut addons: Vec<_> = addons
            .into_iter()
            .take(MAX_ADDONS)
            .filter(|(name, version)| valid_identity(name) && valid_identity(version))
            .collect();
        addons.sort_unstable_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        addons.dedup();
        Self {
            version: valid_identity(version).then(|| Arc::from(version)),
            addons: addons.into(),
            ..Self::default()
        }
    }

    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    pub fn addons(&self) -> impl Iterator<Item = (&str, &str)> {
        self.addons
            .iter()
            .map(|(name, version)| (name.as_str(), version.as_str()))
    }

    pub fn with_catalog(mut self, catalog: Catalog) -> Self {
        self.catalog = catalog;
        self.patterns = Arc::default();
        self
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub(crate) fn line_dialect(&self) -> LineDialect {
        match self.catalog.line_dialect() {
            Some(CatalogLineDialect::LegacyHash) => LineDialect::Legacy,
            Some(CatalogLineDialect::QuotedHash) => LineDialect::QuotedHash,
            None => LineDialect::Unknown,
        }
    }

    pub(crate) fn patterns(&self) -> &PatternIndex {
        self.patterns
            .get_or_init(|| PatternIndex::new(&self.catalog))
    }
}

fn valid_identity(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_IDENTITY_BYTES && !value.chars().any(char::is_control)
}
