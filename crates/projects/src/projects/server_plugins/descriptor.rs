use saphyr::{Yaml, YamlLoader};
use saphyr_parser::{Event, Parser, ScalarStyle, SpannedEventReceiver};
use serde::Deserialize;

use super::{
    MAX_AUTHORS, MAX_DEPENDENCIES, MAX_PROVIDES, PluginDependency, PluginLoadOrder,
    PluginLoadPhase, PluginManifest, PluginPlatform, description, field,
};

// Размер дескриптора ограничен отдельно; большой список команд и прав
// не должен отбрасываться по старому лимиту 4096 событий.
const MAX_EVENTS: usize = 262_144;
const MAX_DEPTH: usize = 32;

pub(super) fn parse(platform: PluginPlatform, bytes: &[u8]) -> Option<PluginManifest> {
    let source = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    if platform == PluginPlatform::Velocity {
        velocity(source)
    } else {
        yaml(platform, source)
    }
}

fn yaml(platform: PluginPlatform, source: &str) -> Option<PluginManifest> {
    let mut loader = YamlLoader::<Yaml>::default();
    // Версия 1.0 — строковые метаданные дескриптора, не число. Передаём
    // скаляры как исходные значения без вычислений или разворачивания ссылок.
    loader.early_parse(false);
    let mut depth = 0;
    for (index, event) in Parser::new_from_str(source).enumerate() {
        let (event, span) = event.ok()?;
        if index == MAX_EVENTS {
            return None;
        }
        match &event {
            Event::MappingStart(0, None) | Event::SequenceStart(0, None) => {
                if depth == MAX_DEPTH {
                    return None;
                }
                depth += 1;
            }
            Event::MappingEnd | Event::SequenceEnd => depth -= 1,
            Event::Scalar(_, _, 0, None) => {}
            Event::MappingStart(..)
            | Event::SequenceStart(..)
            | Event::Scalar(..)
            | Event::Alias(_) => return None,
            _ => {}
        }
        loader.on_event(event, span);
        if loader.error().is_some() {
            return None;
        }
    }
    let documents = loader.into_documents();
    let [Yaml::Mapping(document)] = documents.as_slice() else {
        return None;
    };
    let mut authors = Vec::new();
    if let Some(author) = value(document, "author")?
        .and_then(yaml_text)
        .and_then(field)
    {
        authors.push(author.to_owned());
    }
    if let Some(list) = value(document, "authors")?.and_then(Yaml::as_vec) {
        for author in list.iter().filter_map(yaml_text).filter_map(field) {
            if !authors.iter().any(|name| name == author) {
                authors.push(author.to_owned());
                if authors.len() > MAX_AUTHORS {
                    return None;
                }
            }
        }
    }
    let mut dependencies = Vec::new();
    match platform {
        PluginPlatform::Bukkit => {
            list_dependencies(
                document,
                &mut dependencies,
                "depend",
                true,
                PluginLoadOrder::Before,
            )?;
            list_dependencies(
                document,
                &mut dependencies,
                "softdepend",
                false,
                PluginLoadOrder::Before,
            )?;
            list_dependencies(
                document,
                &mut dependencies,
                "loadbefore",
                false,
                PluginLoadOrder::After,
            )?;
        }
        PluginPlatform::Bungee => {
            list_dependencies(
                document,
                &mut dependencies,
                "depends",
                true,
                PluginLoadOrder::Before,
            )?;
            list_dependencies(
                document,
                &mut dependencies,
                "softDepends",
                false,
                PluginLoadOrder::Before,
            )?;
        }
        PluginPlatform::Paper => {
            if let Some(phases) = value(document, "dependencies")?.and_then(Yaml::as_mapping) {
                for (key, phase) in [
                    ("bootstrap", PluginLoadPhase::Bootstrap),
                    ("server", PluginLoadPhase::Server),
                ] {
                    if let Some(list) = value(phases, key)?.and_then(Yaml::as_mapping) {
                        for (name, options) in list {
                            if dependencies.len() == MAX_DEPENDENCIES {
                                return None;
                            }
                            let name = field(yaml_text(name)?)?.to_owned();
                            let options = options.as_mapping()?;
                            let boolean = |key| match value(options, key)? {
                                None => Some(None),
                                Some(node) => {
                                    let text = yaml_text(node)?;
                                    if text.eq_ignore_ascii_case("true") {
                                        Some(Some(true))
                                    } else if text.eq_ignore_ascii_case("false") {
                                        Some(Some(false))
                                    } else {
                                        None
                                    }
                                }
                            };
                            let load = match value(options, "load")? {
                                None => None,
                                Some(node) => Some(match yaml_text(node)? {
                                    "BEFORE" => PluginLoadOrder::Before,
                                    "AFTER" => PluginLoadOrder::After,
                                    "OMIT" => PluginLoadOrder::Omit,
                                    _ => return None,
                                }),
                            };
                            dependencies.push(PluginDependency {
                                name,
                                required: boolean("required")?,
                                phase: Some(phase),
                                load,
                                join_classpath: boolean("join-classpath")?,
                            });
                        }
                    }
                }
            }
        }
        PluginPlatform::Velocity => return None,
    }
    let text = |key| {
        Some(
            value(document, key)?
                .and_then(yaml_text)
                .and_then(field)
                .map(str::to_owned),
        )
    };
    let provides = if matches!(platform, PluginPlatform::Bukkit | PluginPlatform::Paper) {
        match value(document, "provides")? {
            None => Vec::new(),
            Some(node) => {
                let names = node.as_vec()?;
                if names.len() > MAX_PROVIDES {
                    return None;
                }
                names
                    .iter()
                    .map(|name| field(yaml_text(name)?).map(str::to_owned))
                    .collect::<Option<Vec<_>>>()?
            }
        }
    } else {
        Vec::new()
    };
    Some(PluginManifest {
        platform,
        name: text("name")??,
        main_class: text("main")??,
        id: None,
        version: text("version")?,
        api_version: text("api-version")?,
        description: value(document, "description")?
            .and_then(yaml_text)
            .and_then(description)
            .map(str::to_owned),
        website: text("website")?,
        bootstrapper: text("bootstrapper")?,
        loader: text("loader")?,
        authors,
        provides,
        dependencies,
    })
}

fn value<'a, 's>(map: &'a saphyr::Mapping<'s>, name: &str) -> Option<Option<&'a Yaml<'s>>> {
    // Значения YAML сохранены без преобразования; одинаковые имена,
    // записанные с разными кавычками, тоже не должны разрешать дубликаты.
    let mut matching = map
        .iter()
        .filter_map(|(key, value)| (yaml_text(key) == Some(name)).then_some(value));
    let first = matching.next();
    matching.next().is_none().then_some(first)
}

fn yaml_text<'a>(node: &'a Yaml<'_>) -> Option<&'a str> {
    match node {
        Yaml::Representation(value, ScalarStyle::Plain, _)
            if value.is_empty() || value == "~" || value.eq_ignore_ascii_case("null") =>
        {
            None
        }
        Yaml::Representation(value, _, _) => Some(value),
        _ => None,
    }
}

fn list_dependencies(
    map: &saphyr::Mapping<'_>,
    list: &mut Vec<PluginDependency>,
    key: &str,
    required: bool,
    load: PluginLoadOrder,
) -> Option<()> {
    if let Some(dependencies) = value(map, key)?.and_then(Yaml::as_vec) {
        if dependencies.len() > MAX_DEPENDENCIES.saturating_sub(list.len()) {
            return None;
        }
        for dependency in dependencies {
            list.push(PluginDependency {
                name: field(yaml_text(dependency)?)?.to_owned(),
                required: Some(required),
                phase: None,
                load: Some(load),
                join_classpath: None,
            });
        }
    }
    Some(())
}

#[derive(Deserialize)]
struct VelocityDescriptor {
    id: String,
    name: Option<String>,
    version: Option<String>,
    main: String,
    description: Option<String>,
    url: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    dependencies: Vec<VelocityDependency>,
}

#[derive(Deserialize)]
struct VelocityDependency {
    id: String,
    #[serde(default)]
    optional: bool,
}

fn velocity(source: &str) -> Option<PluginManifest> {
    let manifest: VelocityDescriptor = serde_json::from_str(source).ok()?;
    if manifest.authors.len() > MAX_AUTHORS || manifest.dependencies.len() > MAX_DEPENDENCIES {
        return None;
    }
    let id = field(&manifest.id)?.to_owned();
    let text = |value: Option<String>| value.as_deref().and_then(field).map(str::to_owned);
    Some(PluginManifest {
        platform: PluginPlatform::Velocity,
        name: text(manifest.name).unwrap_or_else(|| id.clone()),
        main_class: field(&manifest.main)?.to_owned(),
        id: Some(id),
        version: text(manifest.version),
        api_version: None,
        description: manifest
            .description
            .as_deref()
            .and_then(description)
            .map(str::to_owned),
        website: text(manifest.url),
        bootstrapper: None,
        loader: None,
        authors: manifest
            .authors
            .iter()
            .filter_map(|name| field(name))
            .map(str::to_owned)
            .collect(),
        provides: Vec::new(),
        dependencies: manifest
            .dependencies
            .iter()
            .map(|dep| {
                Some(PluginDependency {
                    name: field(&dep.id)?.to_owned(),
                    required: Some(!dep.optional),
                    phase: None,
                    load: None,
                    join_classpath: None,
                })
            })
            .collect::<Option<_>>()?,
    })
}
