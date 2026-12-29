//! Версионный каталог событий Minecraft. Только подтверждённые
//! немузикальные эффекты допускаются к предзагрузке и предпросмотру.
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
pub(crate) use repository::{
    CACHE_ENTRIES, CACHE_LIMIT, CACHE_LOCK, PLAN_LOCK, audio_cache_name, metadata_cache_name,
    staging_name,
};
pub use repository::{SoundCacheSnapshot, SoundPreloadProgress, SoundRepository};

const MAX_EVENTS: usize = 10_000;
const MAX_VARIANTS: usize = 256;
const MAX_TOTAL_VARIANTS: usize = 64_000;
const MAX_REFERENCES: usize = 32_000;
const MAX_ALIAS_DEPTH: usize = 16;
pub const MAX_FAVORITES: usize = 512;
const MAX_EFFECT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DEFINITIONS_BYTES: u64 = 2 * 1024 * 1024;
const SOUND_DEFINITIONS: &str = "minecraft/sounds.json";

use msstudio_extensions::resource_id;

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
                | "horn"
                | "allay"
                | "fanfare"
                | "jingle"
                | "soundtrack"
                | "soundtracks"
                | "anthem"
        )
    })
}

// Музыкальная заставка достижения не является обычным сигналом UI.
fn musical_jingle(id: &str) -> bool {
    matches!(
        id,
        "minecraft:ui.toast.challenge_complete"
            | "ui/toast/challenge_complete"
            | "minecraft:entity.player.levelup"
            | "random/levelup"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaterTransition {
    Enter,
    Exit,
}

fn water_transition_event(id: &str) -> Option<WaterTransition> {
    match id {
        "minecraft:ambient.underwater.enter" => Some(WaterTransition::Enter),
        "minecraft:ambient.underwater.exit" => Some(WaterTransition::Exit),
        _ => None,
    }
}

fn water_transition_leaf(name: &str) -> Option<WaterTransition> {
    match name {
        "minecraft/sounds/ambient/underwater/enter1.ogg"
        | "minecraft/sounds/ambient/underwater/enter2.ogg"
        | "minecraft/sounds/ambient/underwater/enter3.ogg" => Some(WaterTransition::Enter),
        "minecraft/sounds/ambient/underwater/exit1.ogg"
        | "minecraft/sounds/ambient/underwater/exit2.ogg"
        | "minecraft/sounds/ambient/underwater/exit3.ogg" => Some(WaterTransition::Exit),
        _ => None,
    }
}

fn effect_recording(event: &str, name: &str, depth: usize) -> bool {
    match (water_transition_event(event), water_transition_leaf(name)) {
        // Это короткие переходы входа/выхода из воды, а не произвольное
        // окружение. Разрешена только прямая запись своего события.
        (Some(event), Some(leaf)) => depth == 0 && event == leaf,
        (None, None) => effect_leaf(name),
        _ => false,
    }
}

fn effect_event(id: &str) -> bool {
    let Some(path) = id.strip_prefix("minecraft:") else {
        return false;
    };
    !forbidden(id)
        && !musical_jingle(id)
        && (water_transition_event(id).is_some()
            || [
                "block.",
                "entity.",
                "item.",
                "ui.",
                "weather.",
                "enchant.",
                "particle.",
            ]
            .iter()
            .any(|prefix| path.starts_with(prefix)))
}

fn effect_leaf(name: &str) -> bool {
    let Some(path) = name
        .strip_prefix("minecraft/sounds/")
        .and_then(|path| path.strip_suffix(".ogg"))
    else {
        return false;
    };
    !forbidden(path)
        && !musical_jingle(path)
        && (water_transition_leaf(name).is_some()
            || [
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
                "ambient/weather/",
                "fireworks/",
                "tile/piston/",
                "enchant/thorns/",
                "enchant/soulspeed/",
            ]
            .iter()
            .any(|prefix| path.starts_with(prefix)))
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
        imitation_only: bool,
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
                // Нотное событие imitation никогда не становится доступным.
                // Но его точная ссылка на обычный звуковой эффект не
                // превращает сам исходный эффект в музыку (например fuse).
                let approved_imitation = (imitation_only
                    || (depth == 0 && id.starts_with("minecraft:block.note_block.imitate.")))
                    && !excluded
                    && effect_event(&name);
                self.variants(
                    &name,
                    permitted && !excluded,
                    approved_imitation,
                    depth + 1,
                    output,
                )?;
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
            let recording = effect_recording(id, &path, depth);
            let allowed = permitted && !excluded && recording && asset.is_some();
            let denied_only_as_imitation =
                imitation_only && !excluded && effect_event(id) && recording;
            if !allowed
                && !denied_only_as_imitation
                && let Some(asset) = &asset
            {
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
        resolver.variants(id, true, false, 0, &mut output)?;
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

/// Синтетическая метаинформация для проверок UI/состояния. Не авторизует
/// сетевую загрузку: любая отсутствующая запись требует свежего каталога.
#[cfg(any(test, feature = "test-support"))]
pub fn fixture_catalog(version: &str) -> SoundCatalog {
    let objects = BTreeMap::from([
        (
            "minecraft/sounds/random/eat1.ogg".into(),
            Asset {
                hash: "1".repeat(40),
                size: 128,
            },
        ),
        (
            "minecraft/sounds/random/drink.ogg".into(),
            Asset {
                hash: "2".repeat(40),
                size: 128,
            },
        ),
    ]);
    catalog(version, r#"{"entity.generic.eat":{"sounds":["random/eat1"]},"entity.generic.drink":{"sounds":["random/drink"]}}"#, &objects, false).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(marker: char) -> Asset {
        Asset {
            hash: marker.to_string().repeat(40),
            size: 128,
        }
    }

    #[test]
    fn direct_underwater_transitions_do_not_enable_other_ambient_sources() {
        let objects = BTreeMap::from([
            (
                "minecraft/sounds/ambient/underwater/enter1.ogg".into(),
                object('1'),
            ),
            (
                "minecraft/sounds/ambient/underwater/enter2.ogg".into(),
                object('2'),
            ),
            (
                "minecraft/sounds/ambient/underwater/enter3.ogg".into(),
                object('3'),
            ),
            (
                "minecraft/sounds/ambient/underwater/exit1.ogg".into(),
                object('4'),
            ),
            (
                "minecraft/sounds/ambient/underwater/exit2.ogg".into(),
                object('5'),
            ),
            (
                "minecraft/sounds/ambient/underwater/exit3.ogg".into(),
                object('6'),
            ),
            (
                "minecraft/sounds/ambient/underwater/loop.ogg".into(),
                object('7'),
            ),
        ]);
        let parsed = catalog(
            "26.2",
            r#"{
                "ambient.underwater.enter":{"sounds":["ambient/underwater/enter1","ambient/underwater/enter2","ambient/underwater/enter3"]},
                "ambient.underwater.exit":{"sounds":["ambient/underwater/exit1","ambient/underwater/exit2","ambient/underwater/exit3"]},
                "ambient.underwater.loop":{"sounds":["ambient/underwater/loop"]}
            }"#,
            &objects,
            false,
        ).unwrap();
        for group in ["enter", "exit"] {
            for index in 0..3 {
                assert!(
                    parsed
                        .preview(&format!("minecraft:ambient.underwater.{group}"), index)
                        .is_some()
                );
            }
        }
        assert!(
            parsed
                .preview("minecraft:ambient.underwater.loop", 0)
                .is_none()
        );
    }

    #[test]
    fn underwater_transition_rejects_mismatched_streamed_or_aliased_recordings() {
        let objects = BTreeMap::from([
            (
                "minecraft/sounds/ambient/underwater/enter1.ogg".into(),
                object('1'),
            ),
            (
                "minecraft/sounds/ambient/underwater/exit1.ogg".into(),
                object('2'),
            ),
            (
                "minecraft/sounds/ambient/underwater/exit2.ogg".into(),
                object('3'),
            ),
            (
                "minecraft/sounds/ambient/underwater/exit3.ogg".into(),
                object('4'),
            ),
            ("minecraft/sounds/music/ambience.ogg".into(), object('4')),
        ]);
        let parsed = catalog(
            "26.2",
            r#"{
                "ambient.underwater.enter":{"sounds":["ambient/underwater/enter1","ambient/underwater/exit1"]},
                "ambient.underwater.exit":{"sounds":[{"name":"ambient/underwater/exit2","stream":true},"ambient/underwater/exit3"]},
                "entity.example.alias":{"sounds":[{"name":"ambient.underwater.enter","type":"event"}]}
            }"#,
            &objects,
            false,
        ).unwrap();
        assert!(parsed.events().iter().all(|event| !event.available()));
    }

    #[test]
    fn explicit_event_variants_copy_event_ids_and_never_resolve_music_aliases() {
        let objects = BTreeMap::from([
            ("minecraft/sounds/random/eat1.ogg".into(), object('1')),
            ("minecraft/sounds/random/eat2.ogg".into(), object('2')),
            ("minecraft/sounds/random/drink.ogg".into(), object('3')),
            ("minecraft/sounds/random/fuse.ogg".into(), object('4')),
            ("minecraft/sounds/music/menu.ogg".into(), object('5')),
            ("minecraft/sounds/random/disguised.ogg".into(), object('5')),
            (
                "minecraft/sounds/ambient/weather/thunder.ogg".into(),
                object('6'),
            ),
            (
                "minecraft/sounds/mob/cat/stray_meow.ogg".into(),
                object('7'),
            ),
            ("minecraft/sounds/random/stream.ogg".into(), object('8')),
            (
                "minecraft/sounds/ui/toast/challenge_complete.ogg".into(),
                object('9'),
            ),
            (
                "minecraft/sounds/random/disguised_ui.ogg".into(),
                object('9'),
            ),
        ]);
        let data = r#"{
            "entity.generic.eat":{"sounds":["random/eat1","random/eat2","random/eat1"]},
            "entity.generic.drink":{"sounds":["random/drink"]},
            "entity.creeper.primed":{"sounds":["random/fuse"]},
            "block.note_block.imitate.creeper":{"sounds":[{"name":"entity.creeper.primed","type":"event"}]},
            "music.menu":{"sounds":["music/menu"]},
            "entity.fake":{"sounds":[{"name":"music.menu","type":"event"},"random/disguised"]},
            "entity.lightning_bolt.thunder":{"sounds":["ambient/weather/thunder"]},
            "entity.cat.ambient":{"sounds":["mob/cat/stray_meow"]},
            "entity.example.stream":{"sounds":[{"name":"random/stream","stream":true}]},
            "ui.toast.challenge_complete":{"sounds":["ui/toast/challenge_complete"]},
            "entity.example.hidden":{"sounds":["random/disguised_ui"]},
            "entity.example.cycle":{"sounds":[{"name":"entity.example.cycle","type":"event"}]}
        }"#;
        let catalog = catalog("26.2", data, &objects, true).unwrap();
        let eat = catalog.event("minecraft:entity.generic.eat").unwrap();
        assert_eq!(eat.id.as_ref(), "minecraft:entity.generic.eat");
        assert_eq!(eat.variants.len(), 2);
        assert!(eat.available());
        for id in [
            "entity.generic.eat",
            "entity.generic.drink",
            "entity.creeper.primed",
            "entity.lightning_bolt.thunder",
            "entity.cat.ambient",
        ] {
            assert!(
                catalog.preview(&format!("minecraft:{id}"), 0).is_some(),
                "{id}"
            );
        }
        for id in [
            "block.note_block.imitate.creeper",
            "music.menu",
            "entity.fake",
            "entity.example.stream",
            "entity.example.cycle",
            "ui.toast.challenge_complete",
            "entity.example.hidden",
        ] {
            let id = format!("minecraft:{id}");
            assert!(!catalog.event(&id).unwrap().available());
            assert!(catalog.preview(&id, 0).is_none());
        }
        assert!(catalog.preview("minecraft:entity.generic.eat", 2).is_none());
    }

    #[test]
    fn favorites_and_identifiers_are_bounded_canonical_nonpaths() {
        assert!(valid_favorite_ids(&[
            "minecraft:entity.generic.eat".into(),
            "minecraft:entity.generic.drink".into()
        ]));
        for invalid in [
            "entity.generic.eat",
            "Minecraft:entity.generic.eat",
            "minecraft:../music",
            "minecraft:a//b",
            "minecraft:a\\b",
            "minecraft:a:b",
            "minecraft:",
        ] {
            assert!(!valid_favorite_ids(&[invalid.into()]), "{invalid}");
        }
        assert!(!valid_favorite_ids(&vec![
            "minecraft:entity.generic.eat"
                .into();
            2
        ]));
        assert!(
            catalog(
                "26.2",
                r#"{"bad/../id":{"sounds":[]}}"#,
                &BTreeMap::new(),
                true
            )
            .is_err()
        );
        assert!(
            catalog(
                "26.2",
                r#"{"same":{"sounds":[]},"minecraft:same":{"sounds":[]}}"#,
                &BTreeMap::new(),
                true
            )
            .is_err()
        );
    }
}
