//! Декларативный API v1. Не содержит загрузчика JVM, файлового или UI API.
mod manifest;
mod preferences;
mod required;
mod validation;

pub use manifest::{
    Constraint, KeyCompletion, KeyCompletionSource, MAX_EXTENSIONS, MAX_MANIFEST_BYTES, Manifest,
    Registry, Rule, ScalarSuggestion,
};
pub use preferences::DisabledExtensions;
pub use validation::{Finding, Reason, validate};
