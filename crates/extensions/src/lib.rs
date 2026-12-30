//! Декларативный API v1. Не содержит загрузчика JVM, файлового или UI API.
mod catalog_id;
pub mod language;
mod manifest;
mod preferences;
mod required;
mod validation;

pub use catalog_id::{canonical_resource_id, resource_id, resource_id_prefix};
pub use manifest::{
    CatalogSource, CatalogValueFilter, Constraint, KeyCompletion, KeyCompletionSource,
    MAX_EXTENSIONS, MAX_MANIFEST_BYTES, Manifest, Registry, Rule, ScalarSuggestion,
    ValueSuggestions, catalog_string_literal,
};
pub use preferences::DisabledExtensions;
pub use validation::{Finding, Reason, validate};
