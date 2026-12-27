//! Ограниченная схема основных серверных настроек и доказанные диапазоны
//! существующих значений. Не открывает файлы и не сериализует документы.
use std::{ops::Range, path::Path, sync::Arc};

use crate::localization::Key;

pub(crate) const MAX_CONFIG_BYTES: usize = 256 * 1024;
pub const MAX_CONFIGURATION_SECRET_BYTES: usize = 4096;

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
pub enum ConfigurationGroup {
    General,
    Worlds,
    Players,
    Other,
    Security,
}

impl ConfigurationGroup {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Worlds,
        Self::Players,
        Self::Other,
        Self::Security,
    ];

    pub fn label(self) -> Key {
        match self {
            Self::General => Key::ConfigurationGroupGeneral,
            Self::Worlds => Key::ConfigurationGroupWorlds,
            Self::Players => Key::ConfigurationGroupPlayers,
            Self::Other => Key::ConfigurationGroupOther,
            Self::Security => Key::ConfigurationGroupSecurity,
        }
    }
}

use ConfigurationGroup::{General, Other, Players, Security, Worlds};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConfigurationValue {
    Bool(bool),
    Integer(i32),
    Choice(u8),
    /// Проекция подтверждает наличие ключа, но не хранит секрет или его длину.
    SecretPresent,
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
    Secret,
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
            Self::Secret => None,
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
    pub group: ConfigurationGroup,
    pub path: &'static [&'static str],
    pub label: Key,
    pub kind: ConfigurationValueKind,
}

const fn field(
    group: ConfigurationGroup,
    path: &'static [&'static str],
    label: Key,
    kind: ConfigurationValueKind,
) -> ConfigurationFieldSpec {
    ConfigurationFieldSpec {
        group,
        path,
        label,
        kind,
    }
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
    field(
        Players,
        &["max-players"],
        Key::ConfigurationMaxPlayers,
        NONNEGATIVE,
    ),
    field(
        General,
        &["server-port"],
        Key::ConfigurationPort,
        integer(1, 65535),
    ),
    field(
        General,
        &["gamemode"],
        Key::ConfigurationGamemode,
        ConfigurationValueKind::Choice(GAMEMODES),
    ),
    field(
        General,
        &["difficulty"],
        Key::ConfigurationDifficulty,
        ConfigurationValueKind::Choice(DIFFICULTIES),
    ),
    field(
        Worlds,
        &["view-distance"],
        Key::ConfigurationViewDistance,
        integer(2, 32),
    ),
    field(
        Worlds,
        &["simulation-distance"],
        Key::ConfigurationSimulationDistance,
        integer(2, 32),
    ),
    field(Players, &["pvp"], Key::ConfigurationPvp, BOOLEAN),
    field(General, &["hardcore"], Key::ConfigurationHardcore, BOOLEAN),
    field(
        Security,
        &["white-list"],
        Key::ConfigurationWhitelist,
        BOOLEAN,
    ),
    field(
        Security,
        &["enforce-whitelist"],
        Key::ConfigurationEnforceWhitelist,
        BOOLEAN,
    ),
    field(
        Security,
        &["online-mode"],
        Key::ConfigurationOnlineMode,
        BOOLEAN,
    ),
    field(
        Players,
        &["allow-flight"],
        Key::ConfigurationAllowFlight,
        BOOLEAN,
    ),
    field(
        Worlds,
        &["allow-nether"],
        Key::ConfigurationAllowNether,
        BOOLEAN,
    ),
    field(
        Worlds,
        &["spawn-protection"],
        Key::ConfigurationSpawnProtection,
        NONNEGATIVE,
    ),
    field(
        Security,
        &["enforce-secure-profile"],
        Key::ConfigurationSecureProfile,
        BOOLEAN,
    ),
    field(
        Security,
        &["enable-rcon"],
        Key::ConfigurationRconEnabled,
        BOOLEAN,
    ),
    field(
        Security,
        &["rcon.port"],
        Key::ConfigurationRconPort,
        integer(1, 65535),
    ),
    field(
        Security,
        &["rcon.password"],
        Key::ConfigurationRconPassword,
        ConfigurationValueKind::Secret,
    ),
    field(
        Security,
        &["broadcast-rcon-to-ops"],
        Key::ConfigurationRconBroadcast,
        BOOLEAN,
    ),
];

const BUKKIT: &[ConfigurationFieldSpec] = &[
    field(
        Worlds,
        &["settings", "allow-end"],
        Key::ConfigurationAllowEnd,
        BOOLEAN,
    ),
    field(
        Other,
        &["settings", "warn-on-overload"],
        Key::ConfigurationWarnOverload,
        BOOLEAN,
    ),
    field(
        Worlds,
        &["spawn-limits", "monsters"],
        Key::ConfigurationMonsterLimit,
        SIGNED,
    ),
    field(
        Worlds,
        &["spawn-limits", "animals"],
        Key::ConfigurationAnimalLimit,
        SIGNED,
    ),
];

const SPIGOT: &[ConfigurationFieldSpec] = &[
    field(
        Other,
        &["settings", "restart-on-crash"],
        Key::ConfigurationRestartCrash,
        BOOLEAN,
    ),
    field(
        Players,
        &["settings", "sample-count"],
        Key::ConfigurationSampleCount,
        NONNEGATIVE,
    ),
    field(
        Security,
        &["settings", "bungeecord"],
        Key::ConfigurationBungeecord,
        BOOLEAN,
    ),
];

const PAPER_GLOBAL: &[ConfigurationFieldSpec] = &[
    field(
        Players,
        &["misc", "max-joins-per-tick"],
        Key::ConfigurationMaxJoins,
        SIGNED,
    ),
    field(
        Worlds,
        &["chunk-loading-advanced", "auto-config-send-distance"],
        Key::ConfigurationAutoSendDistance,
        BOOLEAN,
    ),
    field(
        Security,
        &["proxies", "velocity", "enabled"],
        Key::ConfigurationVelocityEnabled,
        BOOLEAN,
    ),
    field(
        Security,
        &["proxies", "velocity", "online-mode"],
        Key::ConfigurationVelocityOnlineMode,
        BOOLEAN,
    ),
    field(
        Security,
        &["proxies", "velocity", "secret"],
        Key::ConfigurationVelocitySecret,
        ConfigurationValueKind::Secret,
    ),
];

const PAPER_WORLD_DEFAULTS: &[ConfigurationFieldSpec] = &[
    field(
        Worlds,
        &["chunks", "max-auto-save-chunks-per-tick"],
        Key::ConfigurationMaxAutosaveChunks,
        SIGNED,
    ),
    field(
        Worlds,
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
        let ranges: Vec<_> = match file {
            ConfigurationFile::ServerProperties => {
                let keys: Vec<_> = specs.iter().map(|spec| spec.path[0]).collect();
                crate::domain::properties::scalar_value_ranges(text, &keys)?
                    .into_iter()
                    .map(|range| range.map(|range| (range, true)))
                    .collect()
            }
            _ => {
                let paths: Vec<_> = specs.iter().map(|spec| spec.path).collect();
                crate::domain::yaml::scalar_values(text, &paths)?
                    .into_iter()
                    .map(|value| value.map(|value| (value.range, value.is_string)))
                    .collect()
            }
        };
        let fields = specs
            .iter()
            .zip(ranges)
            .enumerate()
            .filter_map(|(index, (spec, range))| {
                let (range, is_string) = range?;
                let raw = text.get(range.clone())?;
                let value = if matches!(spec.kind, ConfigurationValueKind::Secret) {
                    if !is_string {
                        return None;
                    }
                    SecretLiteral::parse(file, raw)?;
                    ConfigurationValue::SecretPresent
                } else {
                    spec.kind.parse(raw)?
                };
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

    /// Используется только для явного раскрытия пользователем. В доказательстве
    /// и обычной модели формы остаётся только непрозрачный маркер.
    pub(crate) fn secret(&self, text: &str, index: u8) -> Option<String> {
        let (_, literal) = self.secret_literal(text, index)?;
        Some(literal.into_value())
    }

    /// Готовит одну лексему для штатной ReplaceRange. Ни сериализации
    /// документа, ни доступа к файлу здесь нет.
    pub(crate) fn encode_secret(&self, text: &str, index: u8, value: &str) -> Option<String> {
        if value.len() > MAX_CONFIGURATION_SECRET_BYTES {
            return None;
        }
        let (raw, literal) = self.secret_literal(text, index)?;
        if literal.equals(value) {
            return Some(raw.to_owned());
        }
        let encoded = SecretLiteral::encode(self.file, value)?;
        (text.len() - raw.len() + encoded.len() <= MAX_CONFIG_BYTES).then_some(encoded)
    }

    fn secret_literal<'a>(&self, text: &'a str, index: u8) -> Option<(&'a str, SecretLiteral<'a>)> {
        if !self.confirmed
            || !matches!(
                self.file.fields().get(usize::from(index))?.kind,
                ConfigurationValueKind::Secret
            )
        {
            return None;
        }
        let field = self.fields.iter().find(|field| field.index == index)?;
        if field.value != ConfigurationValue::SecretPresent {
            return None;
        }
        let raw = text.get(field.range.clone())?;
        Some((raw, SecretLiteral::parse(self.file, raw)?))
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

/// Однострочный, ограниченный поднабор строк. Не реализуем второй
/// универсальный YAML/Properties декодер только ради полей панели.
/// Borrow даёт подтвердить скаляр без копирования открытого секрета.
struct SecretLiteral<'a> {
    content: &'a str,
    doubled_quote: bool,
}

impl<'a> SecretLiteral<'a> {
    fn parse(file: ConfigurationFile, raw: &'a str) -> Option<Self> {
        if raw.len() > MAX_CONFIGURATION_SECRET_BYTES * 2 + 2 {
            return None;
        }
        let mut doubled_quote = false;
        let (content, length) = if file == ConfigurationFile::ServerProperties {
            if !Self::properties_value(raw) {
                return None;
            }
            (raw, raw.len())
        } else if let Some(content) = raw
            .strip_prefix('\'')
            .and_then(|text| text.strip_suffix('\''))
        {
            let mut length = content.len();
            let mut remaining = content;
            while let Some(index) = remaining.find('\'') {
                remaining = remaining[index + 1..].strip_prefix('\'')?;
                length -= 1;
                doubled_quote = true;
            }
            if !Self::yaml_value(content) {
                return None;
            }
            (content, length)
        } else if let Some(content) = raw
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
        {
            if content.contains(['\\', '"']) || !Self::yaml_value(content) {
                return None;
            }
            (content, content.len())
        } else {
            // Tree-sitter использует core schema, а загрузчик сервера
            // может использовать YAML 1.1. Дата, sexagesimal, числа с `_`,
            // `=`/`<<` и другие неявные типы не считаем доказанной строкой.
            // Сложные случаи однозначны с кавычками.
            if !raw.starts_with(|ch: char| ch.is_alphabetic() || ch == '_')
                || !Self::yaml_value(raw)
                || [
                    "y", "n", "yes", "no", "on", "off", "true", "false", "null", "~",
                ]
                .iter()
                .any(|token| raw.eq_ignore_ascii_case(token))
            {
                return None;
            }
            (raw, raw.len())
        };
        (length <= MAX_CONFIGURATION_SECRET_BYTES).then_some(Self {
            content,
            doubled_quote,
        })
    }

    fn properties_value(value: &str) -> bool {
        // Ведущий пробел потребовал бы escape, а без точной информации
        // о Java Properties loader не гадаем о кодировке не-ASCII байтов.
        !value.starts_with(' ')
            && value
                .bytes()
                .all(|byte| matches!(byte, b' '..=b'~') && byte != b'\\')
    }

    fn yaml_value(value: &str) -> bool {
        value.chars().all(|ch| {
            !ch.is_control()
                && !matches!(
                    ch,
                    '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                )
        })
    }

    fn into_value(self) -> String {
        if self.doubled_quote {
            self.content.replace("''", "'")
        } else {
            self.content.to_owned()
        }
    }

    fn equals(&self, value: &str) -> bool {
        if !self.doubled_quote {
            return self.content == value;
        }
        let mut raw = self.content.bytes();
        for byte in value.bytes() {
            if raw.next() != Some(byte) || byte == b'\'' && raw.next() != Some(b'\'') {
                return false;
            }
        }
        raw.next().is_none()
    }

    fn encode(file: ConfigurationFile, value: &str) -> Option<String> {
        if value.len() > MAX_CONFIGURATION_SECRET_BYTES {
            return None;
        }
        if file == ConfigurationFile::ServerProperties {
            return Self::properties_value(value).then(|| value.to_owned());
        }
        if !Self::yaml_value(value) {
            return None;
        }
        // Каноническая YAML-строка сохраняет семантику `true`, `:` и `#`,
        // а doubled apostrophe является однозначным escape одной строки.
        let mut encoded = String::with_capacity(value.len() + 2);
        encoded.push('\'');
        for ch in value.chars() {
            if ch == '\'' {
                encoded.push('\'');
            }
            encoded.push(ch);
        }
        encoded.push('\'');
        Some(encoded)
    }
}

/// Компактный снимок чтения ещё не открытого документа. Ни исходные
/// байты, ни значение секрета не сохраняются в проекции.
pub(crate) struct ConfigurationProjection {
    pub snapshot: ConfigurationSnapshot,
    pub digest: [u8; 32],
    pub editable: bool,
}

pub(crate) fn configuration_field_supported(
    document: &crate::workspace::PreviewText,
    encoding: Option<crate::workspace::TextEncoding>,
    snapshot: &ConfigurationSnapshot,
    field: &ConfigurationField,
) -> bool {
    use crate::workspace::TextEncoding;
    if snapshot.file != ConfigurationFile::ServerProperties
        || !matches!(
            encoding,
            Some(TextEncoding::Lf { bom: true } | TextEncoding::Crlf { bom: true })
        )
    {
        return true;
    }
    let first = document.line_range(0);
    // BOM может быть частью первой строки Java Properties; не считаем
    // первую лексему доказанной и не пропускаем скрытое продолжение.
    let odd_slash = document.text[first.clone()]
        .bytes()
        .rev()
        .take_while(|&b| b == b'\\')
        .count()
        % 2
        == 1;
    !odd_slash && field.range.start > first.end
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
    fn security_catalog_uses_exact_existing_paths_and_opaque_values() {
        let cases = [
            (
                ConfigurationFile::ServerProperties,
                "enable-rcon=false\nrcon.port=25575\nrcon.password=\nbroadcast-rcon-to-ops=true\nonline-mode=true\nenforce-secure-profile=true\n",
                &[
                    ("enable-rcon", Bool(false)),
                    ("rcon.port", Integer(25575)),
                    ("rcon.password", ConfigurationValue::SecretPresent),
                    ("broadcast-rcon-to-ops", Bool(true)),
                    ("online-mode", Bool(true)),
                    ("enforce-secure-profile", Bool(true)),
                ][..],
            ),
            (
                ConfigurationFile::Spigot,
                "settings:\n  bungeecord: true\n",
                &[("settings.bungeecord", Bool(true))][..],
            ),
            (
                ConfigurationFile::PaperGlobal,
                "proxies:\n  velocity:\n    enabled: false\n    online-mode: true\n    secret: 'example-only' # unchanged\n",
                &[
                    ("proxies.velocity.enabled", Bool(false)),
                    ("proxies.velocity.online-mode", Bool(true)),
                    ("proxies.velocity.secret", ConfigurationValue::SecretPresent),
                ][..],
            ),
        ];
        for (file, text, expected) in cases {
            let snapshot = ConfigurationSnapshot::analyze(Path::new(file.path()), text).unwrap();
            let actual: Vec<_> = snapshot
                .fields
                .iter()
                .map(|field| {
                    let spec = &file.fields()[usize::from(field.index)];
                    assert_eq!(spec.group, ConfigurationGroup::Security);
                    (spec.path.join("."), field.value)
                })
                .collect();
            for (key, value) in expected {
                assert!(
                    actual
                        .iter()
                        .any(|(actual, v)| actual.as_str() == *key && v == value)
                );
            }
            assert_eq!(actual.len(), expected.len());
        }
    }

    #[test]
    fn security_secret_round_trips_one_proven_token_without_touching_neighbors() {
        let cases = [
            (
                ConfigurationFile::ServerProperties,
                "# ordinary comment\r\nrcon.password :  \r\nmax-players=20\r\n",
                "",
                "example:#! =value  ",
                "# ordinary comment\r\nrcon.password :  example:#! =value  \r\nmax-players=20\r\n",
            ),
            (
                ConfigurationFile::PaperGlobal,
                "proxies:\r\n  velocity:\r\n    secret: 'a''b' # keep\r\n    enabled: false\r\n",
                "a'b",
                "true: # тест's",
                "proxies:\r\n  velocity:\r\n    secret: 'true: # тест''s' # keep\r\n    enabled: false\r\n",
            ),
            (
                ConfigurationFile::PaperGlobal,
                "proxies:\n  velocity:\n    secret: example-only # keep",
                "example-only",
                "1:23",
                "proxies:\n  velocity:\n    secret: '1:23' # keep",
            ),
            (
                ConfigurationFile::PaperGlobal,
                "proxies:\n  velocity:\n    secret: \"\"",
                "",
                "false",
                "proxies:\n  velocity:\n    secret: 'false'",
            ),
        ];
        for (file, before, previous, next, expected) in cases {
            let path = Path::new(file.path());
            let snapshot = ConfigurationSnapshot::analyze(path, before).unwrap();
            let field = snapshot
                .fields
                .iter()
                .find(|field| field.value == ConfigurationValue::SecretPresent)
                .unwrap();
            assert!(
                snapshot
                    .secret(before, field.index)
                    .is_some_and(|s| s == previous)
            );
            assert_eq!(
                snapshot
                    .encode_secret(before, field.index, previous)
                    .as_deref(),
                Some(&before[field.range.clone()]),
            );
            let token = snapshot.encode_secret(before, field.index, next).unwrap();
            let mut after = before.to_owned();
            after.replace_range(field.range.clone(), &token);
            assert_eq!(after, expected);
            let transient = snapshot.project(before, &after);
            assert!(!transient.confirmed);
            assert!(transient.secret(&after, field.index).is_none());
            let committed = ConfigurationSnapshot::analyze(path, &after).unwrap();
            assert!(
                committed
                    .secret(&after, field.index)
                    .is_some_and(|s| s == next)
            );
            assert!(
                committed
                    .encode_secret(&after, field.index, "line\nbreak")
                    .is_none()
            );
            let oversized = "x".repeat(MAX_CONFIGURATION_SECRET_BYTES + 1);
            assert!(
                committed
                    .encode_secret(&after, field.index, &oversized)
                    .is_none()
            );
        }
    }

    #[test]
    fn security_refuses_absent_ambiguous_or_unproven_secret() {
        for text in [
            "# rcon.password=example\n",
            "rcon.password   ",
            "rcon.password=duplicate\nrcon.password=",
            "rcon.password=\\\n  continued",
            "rcon.password=\\",
            "rcon.password=escaped\\tvalue",
        ] {
            let snapshot = ConfigurationSnapshot::analyze(Path::new("server.properties"), text);
            assert!(snapshot.is_none_or(|value| value.fields.is_empty()));
        }
        for token in [
            "true",
            "ON",
            "123",
            "2026-12-27",
            "1:23",
            "1_000",
            "=",
            "<<",
            "null",
            "&anchor text",
            "*alias",
            "\"odd\\tvalue\"",
            "",
        ] {
            let text = format!("proxies:\n  velocity:\n    secret: {token}\n");
            let snapshot =
                ConfigurationSnapshot::analyze(Path::new("config/paper-global.yml"), &text);
            assert!(snapshot.is_none_or(|value| value.fields.is_empty()));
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
