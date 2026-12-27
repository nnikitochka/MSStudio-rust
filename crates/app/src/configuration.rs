//! Ограниченная схема основных серверных настроек и доказанные диапазоны
//! существующих значений. Не открывает файлы и не сериализует документы.
use std::{ops::Range, path::Path, sync::Arc};

use crate::localization::Key;

const MAX_CONFIG_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConfigurationFile {
    ServerProperties,
    Bukkit,
    Spigot,
    PaperGlobal,
    PaperWorldDefaults,
}

impl ConfigurationFile {
    pub const ALL: [Self; 5] = [
        Self::ServerProperties,
        Self::Bukkit,
        Self::Spigot,
        Self::PaperGlobal,
        Self::PaperWorldDefaults,
    ];

    pub fn path(self) -> &'static str {
        match self {
            Self::ServerProperties => "server.properties",
            Self::Bukkit => "bukkit.yml",
            Self::Spigot => "spigot.yml",
            Self::PaperGlobal => "config/paper-global.yml",
            Self::PaperWorldDefaults => "config/paper-world-defaults.yml",
        }
    }

    pub(crate) fn for_path(path: &Path) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|file| path == Path::new(file.path()))
    }

    pub fn fields(self) -> &'static [ConfigurationFieldSpec] {
        match self {
            Self::ServerProperties => SERVER_PROPERTIES,
            Self::Bukkit => BUKKIT,
            Self::Spigot => SPIGOT,
            Self::PaperGlobal => PAPER_GLOBAL,
            Self::PaperWorldDefaults => PAPER_WORLD_DEFAULTS,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConfigurationValue {
    Bool(bool),
    Integer(i32),
    Choice(u8),
}

#[derive(Clone, Copy)]
pub struct ConfigurationChoice {
    pub value: &'static str,
    pub label: Key,
}

#[derive(Clone, Copy)]
pub enum ConfigurationValueKind {
    Bool,
    Integer { min: i32, max: i32 },
    Choice(&'static [ConfigurationChoice]),
}

impl ConfigurationValueKind {
    pub(crate) fn parse(self, raw: &str) -> Option<ConfigurationValue> {
        match self {
            Self::Bool => match raw {
                "true" => Some(ConfigurationValue::Bool(true)),
                "false" => Some(ConfigurationValue::Bool(false)),
                _ => None,
            },
            Self::Integer { min, max } => {
                let number: i32 = raw.parse().ok()?;
                // Не переинтерпретируем YAML hex, octal, знаки или escape
                // и не меняем необычное представление исходного скаляра.
                (number.to_string() == raw && (min..=max).contains(&number))
                    .then_some(ConfigurationValue::Integer(number))
            }
            Self::Choice(choices) => choices
                .iter()
                .position(|choice| choice.value == raw)
                .and_then(|index| u8::try_from(index).ok())
                .map(ConfigurationValue::Choice),
        }
    }

    pub(crate) fn encode(self, value: ConfigurationValue) -> Option<String> {
        match (self, value) {
            (Self::Bool, ConfigurationValue::Bool(value)) => Some(value.to_string()),
            (Self::Integer { min, max }, ConfigurationValue::Integer(value))
                if (min..=max).contains(&value) =>
            {
                Some(value.to_string())
            }
            (Self::Choice(choices), ConfigurationValue::Choice(index)) => choices
                .get(usize::from(index))
                .map(|choice| choice.value.into()),
            _ => None,
        }
    }
}

pub struct ConfigurationFieldSpec {
    pub path: &'static [&'static str],
    pub label: Key,
    pub kind: ConfigurationValueKind,
}

const fn field(
    path: &'static [&'static str],
    label: Key,
    kind: ConfigurationValueKind,
) -> ConfigurationFieldSpec {
    ConfigurationFieldSpec { path, label, kind }
}

const fn integer(min: i32, max: i32) -> ConfigurationValueKind {
    ConfigurationValueKind::Integer { min, max }
}

const BOOLEAN: ConfigurationValueKind = ConfigurationValueKind::Bool;
const NONNEGATIVE: ConfigurationValueKind = integer(0, i32::MAX);
const SIGNED: ConfigurationValueKind = integer(i32::MIN, i32::MAX);

const GAMEMODES: &[ConfigurationChoice] = &[
    ConfigurationChoice {
        value: "survival",
        label: Key::ConfigurationSurvival,
    },
    ConfigurationChoice {
        value: "creative",
        label: Key::ConfigurationCreative,
    },
    ConfigurationChoice {
        value: "adventure",
        label: Key::ConfigurationAdventure,
    },
    ConfigurationChoice {
        value: "spectator",
        label: Key::ConfigurationSpectator,
    },
];
const DIFFICULTIES: &[ConfigurationChoice] = &[
    ConfigurationChoice {
        value: "peaceful",
        label: Key::ConfigurationPeaceful,
    },
    ConfigurationChoice {
        value: "easy",
        label: Key::ConfigurationEasy,
    },
    ConfigurationChoice {
        value: "normal",
        label: Key::ConfigurationNormal,
    },
    ConfigurationChoice {
        value: "hard",
        label: Key::ConfigurationHard,
    },
];

const SERVER_PROPERTIES: &[ConfigurationFieldSpec] = &[
    field(&["max-players"], Key::ConfigurationMaxPlayers, NONNEGATIVE),
    field(&["server-port"], Key::ConfigurationPort, integer(1, 65535)),
    field(
        &["gamemode"],
        Key::ConfigurationGamemode,
        ConfigurationValueKind::Choice(GAMEMODES),
    ),
    field(
        &["difficulty"],
        Key::ConfigurationDifficulty,
        ConfigurationValueKind::Choice(DIFFICULTIES),
    ),
    field(
        &["view-distance"],
        Key::ConfigurationViewDistance,
        integer(2, 32),
    ),
    field(
        &["simulation-distance"],
        Key::ConfigurationSimulationDistance,
        integer(2, 32),
    ),
    field(&["pvp"], Key::ConfigurationPvp, BOOLEAN),
    field(&["hardcore"], Key::ConfigurationHardcore, BOOLEAN),
    field(&["white-list"], Key::ConfigurationWhitelist, BOOLEAN),
    field(
        &["enforce-whitelist"],
        Key::ConfigurationEnforceWhitelist,
        BOOLEAN,
    ),
    field(&["online-mode"], Key::ConfigurationOnlineMode, BOOLEAN),
    field(&["allow-flight"], Key::ConfigurationAllowFlight, BOOLEAN),
    field(&["allow-nether"], Key::ConfigurationAllowNether, BOOLEAN),
    field(
        &["spawn-protection"],
        Key::ConfigurationSpawnProtection,
        NONNEGATIVE,
    ),
];

const BUKKIT: &[ConfigurationFieldSpec] = &[
    field(
        &["settings", "allow-end"],
        Key::ConfigurationAllowEnd,
        BOOLEAN,
    ),
    field(
        &["settings", "warn-on-overload"],
        Key::ConfigurationWarnOverload,
        BOOLEAN,
    ),
    field(
        &["spawn-limits", "monsters"],
        Key::ConfigurationMonsterLimit,
        SIGNED,
    ),
    field(
        &["spawn-limits", "animals"],
        Key::ConfigurationAnimalLimit,
        SIGNED,
    ),
];

const SPIGOT: &[ConfigurationFieldSpec] = &[
    field(
        &["settings", "restart-on-crash"],
        Key::ConfigurationRestartCrash,
        BOOLEAN,
    ),
    field(
        &["settings", "sample-count"],
        Key::ConfigurationSampleCount,
        NONNEGATIVE,
    ),
    field(
        &["settings", "bungeecord"],
        Key::ConfigurationBungeecord,
        BOOLEAN,
    ),
];

const PAPER_GLOBAL: &[ConfigurationFieldSpec] = &[
    field(
        &["misc", "max-joins-per-tick"],
        Key::ConfigurationMaxJoins,
        SIGNED,
    ),
    field(
        &["chunk-loading-advanced", "auto-config-send-distance"],
        Key::ConfigurationAutoSendDistance,
        BOOLEAN,
    ),
];

const PAPER_WORLD_DEFAULTS: &[ConfigurationFieldSpec] = &[
    field(
        &["chunks", "max-auto-save-chunks-per-tick"],
        Key::ConfigurationMaxAutosaveChunks,
        SIGNED,
    ),
    field(
        &["collisions", "max-entity-collisions"],
        Key::ConfigurationMaxCollisions,
        SIGNED,
    ),
];

#[derive(Clone)]
pub(crate) struct ConfigurationField {
    pub index: u8,
    pub range: Range<usize>,
    pub value: ConfigurationValue,
}

#[derive(Clone)]
pub(crate) struct ConfigurationSnapshot {
    pub file: ConfigurationFile,
    pub confirmed: bool,
    pub fields: Arc<[ConfigurationField]>,
}

impl ConfigurationSnapshot {
    /// Выполняется только при уже выполняемом анализе документа на worker.
    pub(crate) fn analyze(path: &Path, text: &str) -> Option<Self> {
        let file = ConfigurationFile::for_path(path)?;
        if text.len() > MAX_CONFIG_BYTES {
            return None;
        }
        let specs = file.fields();
        let ranges = match file {
            ConfigurationFile::ServerProperties => {
                let keys: Vec<_> = specs.iter().map(|spec| spec.path[0]).collect();
                crate::domain::properties::scalar_value_ranges(text, &keys)?
            }
            _ => {
                let paths: Vec<_> = specs.iter().map(|spec| spec.path).collect();
                crate::domain::yaml::scalar_value_ranges(text, &paths)?
            }
        };
        let fields = specs
            .iter()
            .zip(ranges)
            .enumerate()
            .filter_map(|(index, (spec, range))| {
                let range = range?;
                let value = spec.kind.parse(text.get(range.clone())?)?;
                Some(ConfigurationField {
                    index: u8::try_from(index).ok()?,
                    range,
                    value,
                })
            })
            .collect::<Vec<_>>()
            .into();
        Some(Self {
            file,
            confirmed: true,
            fields,
        })
    }

    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of_val(self.fields.as_ref())
    }

    /// После изменения исключительно одного доказанного простого
    /// значения новой допустимой лексемой все остальные байты неизменны.
    /// Поэтому пути и новые диапазоны остаются подтверждёнными. В остальных
    /// случаях оставляем только прежние визуальные строки до worker.
    pub(crate) fn project(&self, before: &str, after: &str) -> Self {
        let mut visual = self.clone();
        visual.confirmed = false;
        if !self.confirmed || after.len() > MAX_CONFIG_BYTES {
            return visual;
        }
        if before == after {
            return self.clone();
        }
        let prefix = before
            .bytes()
            .zip(after.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = before.as_bytes()[prefix..]
            .iter()
            .rev()
            .zip(after.as_bytes()[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old_end = before.len() - suffix;
        let delta = after.len() as isize - before.len() as isize;
        let Some(changed) = self
            .fields
            .iter()
            .find(|field| field.range.start <= prefix && old_end <= field.range.end)
        else {
            return visual;
        };
        let Some(end) = changed.range.end.checked_add_signed(delta) else {
            return visual;
        };
        let Some(value) = after.get(changed.range.start..end).and_then(|raw| {
            self.file.fields()[usize::from(changed.index)]
                .kind
                .parse(raw)
        }) else {
            return visual;
        };
        let mut fields = self.fields.to_vec();
        for field in &mut fields {
            if field.index == changed.index {
                field.value = value;
                field.range.end = end;
            } else if field.range.start >= changed.range.end {
                let (Some(start), Some(end)) = (
                    field.range.start.checked_add_signed(delta),
                    field.range.end.checked_add_signed(delta),
                ) else {
                    return visual;
                };
                field.range = start..end;
            }
        }
        Self {
            file: self.file,
            confirmed: true,
            fields: fields.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConfigurationValue::{Bool, Integer};

    #[test]
    fn configuration_exact_existing_fields() {
        let cases = [
            (
                "server.properties",
                "#max-players=10\r\nmax-players : 20\r\npvp=true\r\nworld=untouched\r\n",
                vec![("max-players", Integer(20)), ("pvp", Bool(true))],
            ),
            (
                "bukkit.yml",
                "settings:\n  allow-end: true # keep\nother:\n  allow-end: false\nspawn-limits:\n  monsters: -1\n",
                vec![
                    ("settings.allow-end", Bool(true)),
                    ("spawn-limits.monsters", Integer(-1)),
                ],
            ),
            (
                "spigot.yml",
                "settings:\n  sample-count: 12\n  restart-on-crash: false\n",
                vec![
                    ("settings.restart-on-crash", Bool(false)),
                    ("settings.sample-count", Integer(12)),
                ],
            ),
            (
                "config/paper-global.yml",
                "misc:\n  max-joins-per-tick: 5\nchunk-loading-advanced:\n  auto-config-send-distance: true\n",
                vec![
                    ("misc.max-joins-per-tick", Integer(5)),
                    (
                        "chunk-loading-advanced.auto-config-send-distance",
                        Bool(true),
                    ),
                ],
            ),
            (
                "config/paper-world-defaults.yml",
                "chunks:\n  max-auto-save-chunks-per-tick: 24\ncollisions:\n  max-entity-collisions: 8\n",
                vec![
                    ("chunks.max-auto-save-chunks-per-tick", Integer(24)),
                    ("collisions.max-entity-collisions", Integer(8)),
                ],
            ),
        ];
        for (path, text, expected) in cases {
            let snapshot = ConfigurationSnapshot::analyze(Path::new(path), text).unwrap();
            let actual: Vec<_> = snapshot
                .fields
                .iter()
                .map(|field| {
                    let spec = &snapshot.file.fields()[usize::from(field.index)];
                    assert_eq!(
                        spec.kind.parse(&text[field.range.clone()]),
                        Some(field.value)
                    );
                    (spec.path.join("."), field.value)
                })
                .collect();
            assert_eq!(
                actual,
                expected
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value))
                    .collect::<Vec<_>>(),
                "{path}"
            );
        }
        assert!(
            ConfigurationSnapshot::analyze(
                Path::new("plugins/Other/bukkit.yml"),
                "settings:\n  allow-end: true"
            )
            .is_none()
        );
    }

    #[test]
    fn configuration_refuses_ambiguous_values() {
        for text in [
            "max-players=10\nmax-players=20",
            "max-players=10\nmax\\-players=20",
            "max-players=2\\\n0",
            "max-players=20 # not a Java Properties comment",
            "max-players=020",
        ] {
            assert!(
                ConfigurationSnapshot::analyze(Path::new("server.properties"), text)
                    .is_none_or(|snapshot| snapshot.fields.is_empty()),
                "{text}"
            );
        }
        for text in [
            "settings:\n  allow-end: true\n  allow-end: false\n",
            "anchor: &ref true\nsettings:\n  allow-end: *ref\n",
            "base: &ref {allow-end: true}\nsettings:\n  <<: *ref\n",
            "settings:\n  allow-end: 'true'\n",
            "nested:\n  settings:\n    allow-end: true\n",
            "settings:\n  - allow-end: true\n",
        ] {
            assert!(
                ConfigurationSnapshot::analyze(Path::new("bukkit.yml"), text)
                    .is_none_or(|snapshot| snapshot.fields.is_empty()),
                "{text}"
            );
        }
    }

    #[test]
    fn configuration_projection_proves_only_a_single_valid_scalar_change() {
        let before = "max-players=20\npvp=true\n";
        let snapshot =
            ConfigurationSnapshot::analyze(Path::new("server.properties"), before).unwrap();
        let after = "max-players=1000\npvp=true\n";
        let next = snapshot.project(before, after);
        assert!(next.confirmed);
        assert_eq!(next.fields[0].value, Integer(1000));
        assert_eq!(&after[next.fields[1].range.clone()], "true");
        let third = "max-players=1000\npvp=false\n";
        let next = next.project(after, third);
        assert!(next.confirmed);
        assert_eq!(next.fields[1].value, Bool(false));
        let next = next.project(third, "max-players=1000\nother=false\n");
        assert!(!next.confirmed);
        assert_eq!(next.fields.len(), 2);
    }
}
