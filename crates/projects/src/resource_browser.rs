//! Версионный каталог событий Minecraft. Только явно запрошенные
//! немузикальные звуковые эффекты могут стать удалённым предпросмотром.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt,
    sync::Arc,
};

use crate::minecraft_resources::manifest::{Asset, valid_hash};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};

mod repository;
pub use crate::minecraft_resources::ResourceError as SoundError;
pub use repository::SoundRepository;

const MAX_ID_BYTES: usize = 192;
const MAX_EVENTS: usize = 10_000;
const MAX_VARIANTS: usize = 256;
const MAX_TOTAL_VARIANTS: usize = 64_000;
const MAX_REFERENCES: usize = 32_000;
const MAX_ALIAS_DEPTH: usize = 16;
pub const MAX_FAVORITES: usize = 512;
const MAX_EFFECT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DEFINITIONS_BYTES: u64 = 2 * 1024 * 1024;
const SOUND_DEFINITIONS: &str = "minecraft/sounds.json";

/// Канонический Minecraft ID без двусмысленных/внешних путей.
fn resource_id(raw: &str) -> Option<String> {
    let (namespace, path) = raw.split_once(':').unwrap_or(("minecraft", raw));
    let valid_component = |text: &str| {
        !text.is_empty()
            && text != "."
            && text != ".."
            && text.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            })
    };
    if !valid_component(namespace)
        || !path.split('/').all(valid_component)
        || namespace.len() + 1 + path.len() > MAX_ID_BYTES
    {
        return None;
    }
    Some(format!("{namespace}:{path}"))
}

/// Проверка общего избранного при записи и чтении сеанса, без путей.
pub fn valid_favorite_ids(values: &[String]) -> bool {
    if values.len() > MAX_FAVORITES {
        return false;
    }
    let mut seen = HashSet::new();
    values.iter().all(|id| {
        resource_id(id).is_some_and(|canonical| canonical == *id) && seen.insert(id.as_str())
    })
}

#[derive(Clone, Debug)]
pub struct SoundVariant {
    pub id: Arc<str>,
    /// Доступна строго проверенная немузикальная запись из указанной версии.
    asset: Option<Asset>,
}

impl SoundVariant {
    pub fn available(&self) -> bool {
        self.asset.is_some()
    }
}

#[derive(Clone, Debug)]
pub struct SoundEvent {
    pub id: Arc<str>,
    pub variants: Arc<[SoundVariant]>,
}

impl SoundEvent {
    pub fn available(&self) -> bool {
        self.variants.iter().any(SoundVariant::available)
    }
}

/// Каталог остаётся одним неизменяемым снимком, не копируется по кадрам.
#[derive(Clone, Debug)]
pub struct SoundCatalog {
    version: Arc<str>,
    events: Arc<[SoundEvent]>,
    verified_in_process: bool,
}

impl SoundCatalog {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn events(&self) -> &[SoundEvent] {
        &self.events
    }

    pub fn event(&self, id: &str) -> Option<&SoundEvent> {
        self.events
            .binary_search_by(|event| event.id.as_ref().cmp(id))
            .ok()
            .map(|index| &self.events[index])
    }

    /// Выбор конкретной записи (не случайной игры звукового события).
    pub fn preview(&self, event: &str, index: u16) -> Option<SoundPreview> {
        let event = self.event(event)?;
        let variant = event.variants.get(index as usize)?;
        Some(SoundPreview {
            version: Arc::clone(&self.version),
            event: Arc::clone(&event.id),
            variant: Arc::clone(&variant.id),
            asset: variant.asset.clone()?,
            verified_in_process: self.verified_in_process,
        })
    }
}

/// Нельзя сформировать запрос из произвольного URL/hash или музыкального ID.
/// Только выбранная конкретная допустимая запись подтверждённого каталога.
#[derive(Clone, Debug)]
pub struct SoundPreview {
    version: Arc<str>,
    event: Arc<str>,
    variant: Arc<str>,
    asset: Asset,
    verified_in_process: bool,
}

#[derive(Deserialize)]
struct RawEvent {
    #[serde(default)]
    sounds: Vec<SoundReference>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SoundReference {
    Name(String),
    Object {
        name: String,
        #[serde(rename = "type")]
        kind: Option<String>,
        #[serde(default)]
        stream: bool,
    },
}

impl SoundReference {
    fn parts(&self) -> (&str, bool, bool) {
        match self {
            Self::Name(name) => (name, false, false),
            Self::Object { name, kind, stream } => (
                name,
                kind.as_deref() == Some("event"),
                *stream || !matches!(kind.as_deref(), None | Some("sound" | "event")),
            ),
        }
    }
}

struct Definitions(BTreeMap<String, RawEvent>);

impl<'de> Deserialize<'de> for Definitions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DefinitionVisitor;
        impl<'de> Visitor<'de> for DefinitionVisitor {
            type Value = Definitions;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("ограниченный каталог событий звуков Minecraft")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut events = BTreeMap::new();
                let mut references = 0usize;
                while let Some((raw, event)) = map.next_entry::<String, RawEvent>()? {
                    let id = resource_id(&raw)
                        .ok_or_else(|| de::Error::custom("недопустимый ID события"))?;
                    references = references
                        .checked_add(event.sounds.len())
                        .ok_or_else(|| de::Error::custom("слишком много вариантов"))?;
                    if events.len() >= MAX_EVENTS
                        || references > MAX_REFERENCES
                        || events.insert(id, event).is_some()
                    {
                        return Err(de::Error::custom("недопустимый каталог событий"));
                    }
                }
                Ok(Definitions(events))
            }
        }
        deserializer.deserialize_map(DefinitionVisitor)
    }
}

// Разрешаем только положительно классифицируемые эффекты. Даже если
// одно событие ссылается на другое, все звенья и конкретный файл должны
// удовлетворять правилам; музыкальные, длительные stream и неопределённые
// источники остаются лишь метаданными, без удалённой загрузки записи.
fn forbidden(id: &str) -> bool {
    id.split([':', '/', '.', '_', '-']).any(|part| {
        matches!(
            part,
            "music"
                | "musical"
                | "record"
                | "records"
                | "disc"
                | "jukebox"
                | "note"
                | "noteblock"
                | "instrument"
                | "song"
                | "songs"
                | "melody"
                | "menu"
                | "ambient"
                | "ambience"
                | "horn"
                | "allay"
        )
    })
}

fn effect_event(id: &str) -> bool {
    let Some(path) = id.strip_prefix("minecraft:") else {
        return false;
    };
    !forbidden(id)
        && ["block.", "entity.", "item.", "ui.", "weather.", "enchant."]
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

fn effect_leaf(name: &str) -> bool {
    let Some(path) = name
        .strip_prefix("minecraft/sounds/")
        .and_then(|path| path.strip_suffix(".ogg"))
    else {
        return false;
    };
    !forbidden(path)
        && [
            "block/",
            "entity/",
            "mob/",
            "item/",
            "random/",
            "ui/",
            "step/",
            "dig/",
            "damage/",
            "weather/",
            "fire/",
            "liquid/",
            "portal/",
            "minecart/",
        ]
        .iter()
        .any(|prefix| path.starts_with(prefix))
}

fn asset_name(id: &str) -> Option<String> {
    let (namespace, path) = id.split_once(':')?;
    Some(format!("{namespace}/sounds/{path}.ogg"))
}

fn valid_asset(asset: &Asset) -> bool {
    valid_hash(&asset.hash) && asset.size > 0 && asset.size <= MAX_EFFECT_BYTES
}

struct Candidate {
    id: String,
    asset: Option<Asset>,
    allowed: bool,
}

struct Resolver<'a> {
    definitions: &'a BTreeMap<String, RawEvent>,
    objects: &'a BTreeMap<String, Asset>,
    blocked_hashes: BTreeSet<String>,
    visited: HashSet<String>,
    remaining: usize,
}

impl Resolver<'_> {
    fn variants(
        &mut self,
        id: &str,
        permitted: bool,
        depth: usize,
        output: &mut BTreeMap<String, Candidate>,
    ) -> Result<(), SoundError> {
        if depth >= MAX_ALIAS_DEPTH || self.remaining == 0 {
            return Err(SoundError::Limit);
        }
        if !self.visited.insert(id.to_owned()) {
            // Цикл не становится произвольной записью для воспроизведения.
            return Ok(());
        }
        let Some(event) = self.definitions.get(id) else {
            self.visited.remove(id);
            return Ok(());
        };
        let permitted = permitted && effect_event(id);
        for reference in &event.sounds {
            self.remaining = self.remaining.checked_sub(1).ok_or(SoundError::Limit)?;
            let (name, alias, excluded) = reference.parts();
            let Some(name) = resource_id(name) else {
                continue;
            };
            if alias {
                self.variants(&name, permitted && !excluded, depth + 1, output)?;
                continue;
            }
            let Some(path) = asset_name(&name) else {
                continue;
            };
            let asset = self
                .objects
                .get(&path)
                .filter(|asset| valid_asset(asset))
                .cloned();
            let allowed = permitted && !excluded && effect_leaf(&path) && asset.is_some();
            if !allowed && let Some(asset) = &asset {
                // Один объект, доступный через запрещённый псевдоним или
                // классификацию, не сможет загружаться под другим именем.
                self.blocked_hashes.insert(asset.hash.clone());
            }
            if let Some(existing) = output.get_mut(&name) {
                existing.allowed &= allowed;
            } else {
                if output.len() >= MAX_VARIANTS {
                    return Err(SoundError::Limit);
                }
                output.insert(
                    name.clone(),
                    Candidate {
                        id: name,
                        asset,
                        allowed,
                    },
                );
            }
        }
        self.visited.remove(id);
        Ok(())
    }
}

fn catalog(
    version: &str,
    definitions: &str,
    objects: &BTreeMap<String, Asset>,
    verified_in_process: bool,
) -> Result<SoundCatalog, SoundError> {
    if definitions.len() as u64 > MAX_DEFINITIONS_BYTES {
        return Err(SoundError::Limit);
    }
    let Definitions(definitions) =
        serde_json::from_str(definitions).map_err(|_| SoundError::Format)?;
    let mut resolver = Resolver {
        definitions: &definitions,
        objects,
        blocked_hashes: objects
            .iter()
            .filter(|(name, _)| name.ends_with(".ogg") && !effect_leaf(name))
            .map(|(_, asset)| asset.hash.clone())
            .collect(),
        visited: HashSet::new(),
        remaining: MAX_TOTAL_VARIANTS,
    };
    let mut events = Vec::with_capacity(definitions.len());
    for id in definitions.keys() {
        let mut output = BTreeMap::new();
        resolver.variants(id, true, 0, &mut output)?;
        events.push((id, output));
    }
    let events = events
        .into_iter()
        .map(|(id, variants)| SoundEvent {
            id: Arc::from(id.as_str()),
            variants: variants
                .into_values()
                .map(|variant| SoundVariant {
                    id: Arc::from(variant.id),
                    asset: variant.asset.filter(|asset| {
                        variant.allowed && !resolver.blocked_hashes.contains(&asset.hash)
                    }),
                })
                .collect::<Vec<_>>()
                .into(),
        })
        .collect::<Vec<_>>()
        .into();
    Ok(SoundCatalog {
        version: Arc::from(version),
        events,
        verified_in_process,
    })
}
