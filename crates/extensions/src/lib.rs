//! Декларативный API v1. Не содержит загрузчика JVM, файлового или UI API.
mod manifest;
mod validation;

pub use manifest::{Constraint, MAX_EXTENSIONS, MAX_MANIFEST_BYTES, Manifest, Registry, Rule};
pub use validation::{Finding, Reason, validate};
