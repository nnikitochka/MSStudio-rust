use std::{
    borrow::Cow,
    path::{Component, Path},
};

use saphyr::Scalar;
use serde::{Deserialize, Serialize};

pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_EXTENSIONS: usize = 64;
const MAX_RULES: usize = 128;
const MAX_DEPTH: usize = 16;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    api_version: u32,
    id: String,
    file: Vec<String>,
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    key_completions: Vec<KeyCompletion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    value_completions: Vec<ValueCompletion>,
}

/// Один подтверждённый каталог; одинаковый wire для ключей и значений.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogSource {
    BukkitMaterials,
    MinecraftSounds,
    BukkitSounds,
    BukkitParticles,
    BukkitPotionEffects,
}

/// Прежнее имя API чтения ключевых подсказок.
pub type KeyCompletionSource = CatalogSource;

fn present_bool<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    bool::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyCompletion {
    path: Vec<String>,
    source: CatalogSource,
    #[serde(
        default,
        deserialize_with = "present_bool",
        skip_serializing_if = "Option::is_none"
    )]
    lowercase: Option<bool>,
}

impl KeyCompletion {
    /// Регистр материала по умолчанию, пока в префиксе нет ASCII-букв.
    pub fn lowercase(&self) -> bool {
        self.lowercase.unwrap_or(false)
    }

    pub fn source(&self) -> CatalogSource {
        self.source
    }

    fn valid(&self) -> bool {
        self.source == CatalogSource::BukkitMaterials || self.lowercase.is_none()
    }
}

/// Статические и динамические записи взаимоисключающие. Поля каждой
/// формы обязательны, посторонние и смешанные записи отклоняются.
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum ValueCompletion {
    Static(StaticValueCompletion),
    Catalog(KeyCompletion),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StaticValueCompletion {
    path: Vec<String>,
    values: Vec<ScalarSuggestion>,
}

impl ValueCompletion {
    fn path(&self) -> &[String] {
        match self {
            Self::Static(completion) => &completion.path,
            Self::Catalog(completion) => &completion.path,
        }
    }
}

pub enum ValueSuggestions<'a> {
    Static(Vec<&'a ScalarSuggestion>),
    Catalog {
        source: CatalogSource,
        lowercase: bool,
        filter: CatalogValueFilter<'a>,
    },
}

/// Все фактические правила этого пути подбираются один раз на запрос,
/// затем проверяются имена обоих регистров без повторного обхода схемы.
pub struct CatalogValueFilter<'a> {
    rules: Vec<&'a Rule>,
}

impl CatalogValueFilter<'_> {
    pub fn accepts(&self, name: &str) -> bool {
        let scalar = Scalar::String(Cow::Borrowed(name));
        self.rules
            .iter()
            .all(|rule| crate::validation::scalar_violation(&scalar, &rule.constraint).is_none())
    }
}

/// Канонический YAML-токен String для проверенного имени каталога.
/// Простые идентификаторы остаются без кавычек, но резервные слова/
/// числа не превращаются в Boolean/Null/Number. Для значений SDK тип
/// сохраняем одинарными кавычками независимо от написания.
pub fn catalog_string_literal(name: &str, value: bool) -> String {
    if !value
        && (crate::canonical_resource_id(name)
            || name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
        && matches!(
            Scalar::parse_from_cow(Cow::Borrowed(name)),
            Scalar::String(_)
        )
    {
        return name.to_owned();
    }
    format!("'{}'", name.replace('\'', "''"))
}

/// Только типизированные скаляры JSON; никаких исполняемых источников.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum ScalarSuggestion {
    Boolean(bool),
    Number(serde_json::Number),
    String(String),
}

impl ScalarSuggestion {
    fn scalar(&self) -> Option<Scalar<'_>> {
        match self {
            Self::Boolean(value) => Some(Scalar::Boolean(*value)),
            Self::String(value) if value.len() <= 256 && !value.chars().any(char::is_control) => {
                Some(Scalar::String(Cow::Borrowed(value)))
            }
            Self::Number(value) => {
                if let Some(integer) = value.as_i64() {
                    Some(Scalar::Integer(integer))
                } else if value.is_f64() {
                    let number = value.as_f64()?;
                    if !number.is_finite() {
                        return None;
                    }
                    Some(Scalar::FloatingPoint(number.into()))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn satisfies(&self, constraint: &Constraint) -> bool {
        self.scalar().is_some_and(|scalar| {
            crate::validation::scalar_violation(&scalar, constraint).is_none()
        })
    }

    pub fn display(&self) -> String {
        match self {
            Self::Boolean(value) => value.to_string(),
            Self::Number(value) => value.to_string(),
            Self::String(value) => value.clone(),
        }
    }

    /// Кавычки у строк всегда сохраняют тип, включая "true", числа и
    /// пробелы. Одинарные кавычки YAML экранируются удвоением.
    pub fn yaml_literal(&self) -> String {
        match self {
            Self::String(value) => catalog_string_literal(value, true),
            _ => self.display(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub(crate) path: Vec<String>,
    pub(crate) constraint: Constraint,
    #[serde(default, skip_serializing_if = "crate::required::is_false")]
    pub(crate) required: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Constraint {
    Integer {
        min: i64,
        max: i64,
    },
    Number {
        min: f64,
        max: f64,
    },
    Boolean,
    String,
    OneOf {
        values: Vec<String>,
        #[serde(default)]
        ignore_case: bool,
    },
    Mapping,
    Sequence,
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err("manifest_limit");
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|_| "invalid_manifest")?;
        if manifest.api_version != 1 {
            return Err("unsupported_api");
        }
        if !crate::preferences::valid_id(&manifest.id) {
            return Err("invalid_id");
        }
        if manifest.file.is_empty()
            || manifest.file.len() > MAX_DEPTH
            || manifest.file.iter().any(|part| !valid_component(part))
            || !manifest
                .file
                .last()
                .is_some_and(|part| part.ends_with(".yml") || part.ends_with(".yaml"))
        {
            return Err("invalid_file");
        }
        if (manifest.rules.is_empty() && manifest.key_completions.is_empty())
            || manifest.rules.len() > MAX_RULES
        {
            return Err("invalid_rules");
        }
        for (index, rule) in manifest.rules.iter().enumerate() {
            if rule.path.is_empty()
                || !valid_config_path(&rule.path)
                || manifest.rules[..index]
                    .iter()
                    .any(|old| old.path == rule.path)
            {
                return Err("invalid_rule_path");
            }
            if !crate::required::valid_rule(rule, &manifest.rules) {
                return Err("invalid_required_rule");
            }
            match &rule.constraint {
                Constraint::Integer { min, max } if min > max => return Err("invalid_bound"),
                Constraint::Number { min, max }
                    if !min.is_finite() || !max.is_finite() || min > max =>
                {
                    return Err("invalid_bound");
                }
                Constraint::OneOf { values, .. }
                    if values.is_empty()
                        || values.len() > 128
                        || values.iter().any(|value| {
                            value.len() > 256 || value.chars().any(char::is_control)
                        }) =>
                {
                    return Err("invalid_values");
                }
                _ => {}
            }
        }
        if manifest.key_completions.len() > MAX_RULES {
            return Err("invalid_key_completions");
        }
        for (index, completion) in manifest.key_completions.iter().enumerate() {
            if !completion.valid()
                || !valid_config_path(&completion.path)
                || manifest.key_completions[..index]
                    .iter()
                    .any(|old| old.path == completion.path)
            {
                return Err("invalid_key_completion_path");
            }
        }
        if manifest.value_completions.len() > MAX_RULES {
            return Err("invalid_value_completions");
        }
        for (index, completion) in manifest.value_completions.iter().enumerate() {
            let Some(rule) = manifest
                .rules
                .iter()
                .find(|rule| rule.path == completion.path())
            else {
                return Err("invalid_value_completion_path");
            };
            if manifest.value_completions[..index]
                .iter()
                .any(|old| old.path() == completion.path())
            {
                return Err("duplicate_value_completion_path");
            }
            match completion {
                ValueCompletion::Static(completion) => {
                    if completion.values.is_empty() || completion.values.len() > 128 {
                        return Err("invalid_value_completions");
                    }
                    for (index, value) in completion.values.iter().enumerate() {
                        if !value.satisfies(&rule.constraint)
                            || completion.values[..index].contains(value)
                        {
                            return Err("invalid_value_completion_scalar");
                        }
                    }
                }
                ValueCompletion::Catalog(completion) => {
                    if !completion.valid() || !matches!(rule.constraint, Constraint::String) {
                        return Err("invalid_value_completion_catalog");
                    }
                }
            }
        }
        Ok(manifest)
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn file_components(&self) -> &[String] {
        &self.file
    }
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }
    /// Подбирает правило для полного пути содержащего mapping, не для
    /// ещё не введённого ключа. `*` соответствует ровно одному сегменту.
    /// Чем меньше `*`, тем конкретнее правило; при равенстве — первое.
    pub fn key_completion(&self, mapping_path: &[String]) -> Option<&KeyCompletion> {
        self.key_completions
            .iter()
            .filter(|rule| path_matches(&rule.path, mapping_path))
            .min_by_key(|rule| rule.path.iter().filter(|part| *part == "*").count())
    }

    /// Именованные дочерние поля существующей карты. Wildcard у родителя
    /// связывает конкретный путь; wildcard вместо имени не является
    /// предложением. Порядок объявления сохраняется без дубликатов.
    pub fn declared_keys(&self, mapping_path: &[String]) -> impl Iterator<Item = &str> {
        let mut seen = std::collections::HashSet::new();
        self.rules.iter().filter_map(move |rule| {
            let (name, parent) = rule.path.split_last()?;
            (name != "*" && path_matches(parent, mapping_path) && seen.insert(name.as_str()))
                .then_some(name.as_str())
        })
    }

    pub fn has_value_completions(&self) -> bool {
        !self.value_completions.is_empty()
    }

    pub fn has_catalog_sources(&self) -> bool {
        !self.key_completions.is_empty()
            || self
                .value_completions
                .iter()
                .any(|rule| matches!(rule, ValueCompletion::Catalog(_)))
    }

    pub fn has_catalog_source(&self, source: CatalogSource) -> bool {
        self.key_completions
            .iter()
            .any(|rule| rule.source == source)
            || self
                .value_completions
                .iter()
                .any(|rule| matches!(rule, ValueCompletion::Catalog(rule) if rule.source == source))
    }

    /// Самая конкретная явно объявленная подсказка. Валидация применяет
    /// ВСЕ совпавшие правила: предлагаемые значения должны пройти каждое.
    pub fn value_completion(&self, path: &[String]) -> Option<ValueSuggestions<'_>> {
        let completion = self
            .value_completions
            .iter()
            .filter(|rule| path_matches(rule.path(), path))
            .min_by_key(|rule| rule.path().iter().filter(|part| *part == "*").count())?;
        let rules: Vec<_> = self
            .rules
            .iter()
            .filter(|rule| path_matches(&rule.path, path))
            .collect();
        Some(match completion {
            ValueCompletion::Static(completion) => ValueSuggestions::Static(
                completion
                    .values
                    .iter()
                    .filter(|value| rules.iter().all(|rule| value.satisfies(&rule.constraint)))
                    .collect(),
            ),
            ValueCompletion::Catalog(completion) => ValueSuggestions::Catalog {
                source: completion.source,
                lowercase: completion.lowercase(),
                filter: CatalogValueFilter { rules },
            },
        })
    }

    pub fn value_suggestions(&self, path: &[String]) -> Option<Vec<&ScalarSuggestion>> {
        match self.value_completion(path)? {
            ValueSuggestions::Static(values) => Some(values),
            ValueSuggestions::Catalog { .. } => None,
        }
    }

    pub fn matches(&self, relative: &Path) -> bool {
        relative
            .components()
            .map(|component| match component {
                Component::Normal(value) => value.to_str(),
                _ => None,
            })
            .eq(self.file.iter().map(|part| Some(part.as_str())))
    }
}

fn path_matches(expected: &[String], actual: &[String]) -> bool {
    expected.len() == actual.len()
        && expected
            .iter()
            .zip(actual)
            .all(|(expected, actual)| expected == "*" || expected == actual)
}

fn valid_config_path(path: &[String]) -> bool {
    path.len() <= MAX_DEPTH
        && path.iter().all(|part| {
            !part.is_empty() && part.len() <= 256 && !part.chars().any(char::is_control)
        })
}

fn valid_component(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 255
        && !matches!(part, "." | "..")
        && !part.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !part.chars().any(char::is_control)
}

#[derive(Default)]
pub struct Registry {
    manifests: Vec<Manifest>,
    disabled: crate::DisabledExtensions,
    suspended: bool,
}

impl Registry {
    /// Если прежние настройки не удалось прочитать, расширения не активируем.
    pub fn for_startup(preferences: Option<&crate::DisabledExtensions>) -> Self {
        Self {
            disabled: preferences.cloned().unwrap_or_default(),
            suspended: preferences.is_none(),
            ..Self::default()
        }
    }

    pub fn manifests(&self) -> &[Manifest] {
        &self.manifests
    }

    pub fn is_active(&self, id: &str) -> bool {
        !self.suspended && self.disabled.is_enabled(id)
    }

    /// Два описания одного файла не объединяются неявно. Первый явно
    /// установленный контракт остаётся активным, конфликт публикуется вызывающим кодом.
    pub fn conflicts(&self, manifest: &Manifest) -> bool {
        self.manifests
            .iter()
            .any(|old| old.id == manifest.id || old.file == manifest.file)
    }

    pub fn register(&mut self, manifest: Manifest) -> Result<(), &'static str> {
        if self.manifests.len() >= MAX_EXTENSIONS {
            return Err("extension_limit");
        }
        if self.conflicts(&manifest) {
            return Err("extension_conflict");
        }
        self.manifests.push(manifest);
        Ok(())
    }

    pub fn matching(&self, relative: &Path) -> Option<&Manifest> {
        self.manifests
            .iter()
            .find(|manifest| manifest.matches(relative) && self.is_active(manifest.id()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"{"api_version":1,"id":"dev.example","file":["plugins","Example","config.yml"],"rules":[{"path":["items","*","count"],"constraint":{"type":"integer","min":1,"max":99}}]}"#;

    #[test]
    fn version_bounds_and_path_are_validated() {
        let manifest = Manifest::parse(VALID.as_bytes()).unwrap();
        assert!(manifest.matches(Path::new("plugins/Example/config.yml")));
        assert!(!manifest.matches(Path::new("plugins/Other/config.yml")));
        assert!(!manifest.matches(Path::new("/plugins/Example/config.yml")));
        for invalid in [
            VALID.replace("\"api_version\":1", "\"api_version\":2"),
            VALID.replace("Example", ".."),
            VALID.replace("\"max\":99", "\"max\":0"),
            VALID.replace("\"type\":\"integer\"", "\"type\":\"eval\""),
        ] {
            assert!(Manifest::parse(invalid.as_bytes()).is_err());
        }
        assert!(Manifest::parse(&vec![b' '; MAX_MANIFEST_BYTES + 1]).is_err());
    }

    #[test]
    fn completion_rules_match_mapping_paths_and_preserve_legacy_manifests() {
        let old = Manifest::parse(VALID.as_bytes()).unwrap();
        let mapping_path = |parts: &[&str]| {
            parts
                .iter()
                .map(|part| (*part).to_owned())
                .collect::<Vec<_>>()
        };
        assert!(old.key_completion(&mapping_path(&["items", "x"])).is_none());
        assert_eq!(
            serde_json::to_value(&old).unwrap(),
            serde_json::from_str::<serde_json::Value>(VALID).unwrap()
        );

        let completion_only = r#"{"api_version":1,"id":"dev.example","file":["plugins","ExamplePlugin","config.yml"],"key_completions":[
            {"path":["groups","*","items"],"source":"bukkit_materials","lowercase":true},
            {"path":["groups","special","items"],"source":"bukkit_materials"},
            {"path":["groups","*","*"],"source":"bukkit_materials"},
            {"path":[],"source":"bukkit_materials"}
        ]}"#;
        let manifest = Manifest::parse(completion_only.as_bytes()).unwrap();
        assert!(manifest.rules().is_empty());
        let ordinary = manifest
            .key_completion(&mapping_path(&["groups", "ordinary", "items"]))
            .unwrap();
        assert_eq!(ordinary.source(), KeyCompletionSource::BukkitMaterials);
        assert!(ordinary.lowercase());
        assert!(
            !manifest
                .key_completion(&mapping_path(&["groups", "special", "items"]))
                .unwrap()
                .lowercase()
        );
        assert!(!manifest.key_completion(&[]).unwrap().lowercase());
        assert!(
            manifest
                .key_completion(&mapping_path(&["groups", "ordinary"]))
                .is_none()
        );
        assert!(
            manifest
                .key_completion(&mapping_path(&["groups", "ordinary", "items", "extra"]))
                .is_none()
        );
        assert!(
            manifest
                .key_completion(&mapping_path(&["other", "ordinary", "items"]))
                .is_none()
        );
    }

    #[test]
    fn malformed_and_oversized_completion_rules_are_rejected() {
        let base = serde_json::json!({"api_version":1,"id":"dev.example","file":["plugins","ExamplePlugin","config.yml"]});
        let rule = serde_json::json!({"path":["groups","*","items"],"source":"bukkit_materials"});
        let parse = |rules| {
            let mut manifest = base.clone();
            manifest["key_completions"] = rules;
            Manifest::parse(&serde_json::to_vec(&manifest).unwrap())
        };
        assert!(parse(serde_json::json!([])).is_err());
        assert!(parse(serde_json::json!([rule.clone(), rule.clone()])).is_err());
        for path in [
            serde_json::json!([""]),
            serde_json::json!(["\n"]),
            serde_json::json!(["x".repeat(257)]),
            serde_json::json!(vec!["groups"; MAX_DEPTH + 1]),
        ] {
            let mut invalid = rule.clone();
            invalid["path"] = path;
            assert!(parse(serde_json::json!([invalid])).is_err());
        }
        let mut invalid = rule.clone();
        invalid["source"] = serde_json::json!("script");
        assert!(parse(serde_json::json!([invalid])).is_err());
        let mut invalid = rule.clone();
        invalid["lowercase"] = serde_json::json!("true");
        assert!(parse(serde_json::json!([invalid])).is_err());
        let too_many = (0..=MAX_RULES)
            .map(|i| serde_json::json!({"path": [i.to_string()],"source":"bukkit_materials"}))
            .collect::<Vec<_>>();
        assert!(parse(serde_json::json!(too_many)).is_err());
    }

    #[test]
    fn disabled_manifest_is_listed_but_not_matched_until_next_startup() {
        let mut preferences = crate::DisabledExtensions::default();
        preferences.set_enabled("dev.example", false).unwrap();
        let mut registry = Registry::for_startup(Some(&preferences));
        registry
            .register(Manifest::parse(VALID.as_bytes()).unwrap())
            .unwrap();
        let target = Path::new("plugins/Example/config.yml");
        assert_eq!(registry.manifests().len(), 1);
        assert!(!registry.is_active("dev.example"));
        assert!(registry.matching(target).is_none());
        preferences.set_enabled("dev.example", true).unwrap();
        assert!(registry.matching(target).is_none()); // runtime snapshot unchanged
        let mut restarted = Registry::for_startup(Some(&preferences));
        restarted
            .register(Manifest::parse(VALID.as_bytes()).unwrap())
            .unwrap();
        assert!(restarted.matching(target).is_some());
        let mut suspended = Registry::for_startup(None);
        suspended
            .register(Manifest::parse(VALID.as_bytes()).unwrap())
            .unwrap();
        assert!(suspended.matching(target).is_none());
    }

    #[test]
    fn conflicts_cannot_replace_installed_schema() {
        let mut registry = Registry::default();
        registry
            .register(Manifest::parse(VALID.as_bytes()).unwrap())
            .unwrap();
        assert!(
            registry
                .register(
                    Manifest::parse(VALID.replace("dev.example", "dev.other").as_bytes()).unwrap()
                )
                .is_err()
        );
        assert_eq!(
            registry
                .matching(Path::new("plugins/Example/config.yml"))
                .unwrap()
                .id(),
            "dev.example"
        );
    }
}

#[cfg(test)]
mod value_tests;

#[cfg(test)]
mod catalog_tests;
