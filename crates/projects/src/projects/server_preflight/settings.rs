use std::{
    io::{self, Read},
    net::IpAddr,
    path::{Component, Path, PathBuf},
};

use saphyr::{Mapping, Yaml, YamlLoader};
use saphyr_parser::{Event, Parser, SpannedEventReceiver};

use crate::project_files::safe_open;

use super::{LaunchContract, properties::Properties, tcp::Address};

const MAX_CONFIG_BYTES: u64 = 256 * 1024;
const MAX_YAML_EVENTS: usize = 16_384;
const MAX_YAML_DEPTH: usize = 24;
const MAX_PATH_BYTES: usize = 1024;
const MAX_PATH_COMPONENTS: usize = 32;

#[derive(Default)]
struct Options<'a> {
    config: Option<&'a str>,
    bukkit: Option<&'a str>,
    host: Option<&'a str>,
    port: Option<&'a str>,
    universe: Option<&'a str>,
    world: Option<&'a str>,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Option<Self> {
        let mut options = Self::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(argument) = args.next() {
            if matches!(argument, "nogui" | "--nogui" | "--nojline" | "--noconsole") {
                continue;
            }
            let (flag, inline) = argument
                .split_once('=')
                .map_or((argument, None), |(key, value)| (key, Some(value)));
            let slot = match flag {
                "-c" | "--config" => &mut options.config,
                "-b" | "--bukkit-settings" => &mut options.bukkit,
                "-h" | "--host" | "--server-ip" => &mut options.host,
                "-p" | "--port" | "--server-port" => &mut options.port,
                "-W" | "--world-dir" | "--universe" | "--world-container" => &mut options.universe,
                "-w" | "--world" | "--level-name" => &mut options.world,
                _ => return None,
            };
            let value = inline.or_else(|| args.next())?;
            if value.starts_with('-') || (value.is_empty() && flag != "--server-ip") {
                return None;
            }
            if slot.replace(value).is_some() {
                return None;
            }
        }
        Some(options)
    }
}

fn options_for_launch<'a>(args: &'a [String], contract: LaunchContract) -> Option<Options<'a>> {
    if contract == LaunchContract::VerifiedPaper {
        Options::parse(args)
    } else {
        match args {
            [] => Some(Options::default()),
            [flag] if matches!(flag.as_str(), "nogui" | "--nogui") => Some(Options::default()),
            _ => None,
        }
    }
}

pub(super) fn standard_plugin_directory(args: &[String], contract: LaunchContract) -> bool {
    contract != LaunchContract::ConventionalVanilla && options_for_launch(args, contract).is_some()
}

#[derive(Eq, PartialEq)]
pub(super) struct Settings {
    pub(super) config: Option<PathBuf>,
    pub(super) address: Option<(Address, u16)>,
    pub(super) world: Option<PathBuf>,
    pub(super) world_config: Option<PathBuf>,
}

impl Settings {
    pub(super) fn read(root: &Path, args: &[String], contract: LaunchContract) -> Option<Self> {
        let options = options_for_launch(args, contract)?;
        let config = relative(options.config.unwrap_or("server.properties"), false)?;
        let bytes = read_optional(root, &config).ok()?;
        let properties = match &bytes {
            Some(bytes) => Properties::parse(bytes)?,
            None => Properties::default(),
        };
        let host = options
            .host
            .or(properties.server_ip.as_deref())
            .unwrap_or("");
        let port = options
            .port
            .or(properties.server_port.as_deref())
            .unwrap_or("25565");
        let address = match host {
            "" => Some(Address::Any),
            host => host_address(host).map(Address::Ip),
        };
        let address = address
            .zip(port.parse::<u16>().ok())
            .filter(|(_, port)| *port != 0);
        let world_name = options
            .world
            .or(properties.level_name.as_deref())
            .unwrap_or("world");
        let unambiguous_world_name = contract == LaunchContract::VerifiedPaper
            || bytes.as_ref().is_none_or(|bytes| {
                bytes.is_ascii()
                    || Properties::parse_latin1(bytes)
                        .is_some_and(|older| older.level_name == properties.level_name)
            });
        let (world, world_config) = match unambiguous_world_name
            .then(|| world_path(root, &options, world_name, contract))
            .flatten()
        {
            Some((world, config)) => (Some(world), config),
            None => (None, None),
        };
        Some(Self {
            config: bytes.map(|_| config),
            address,
            world,
            world_config,
        })
    }
}

fn host_address(host: &str) -> Option<IpAddr> {
    if let Some(ipv6) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        return ipv6.parse::<std::net::Ipv6Addr>().ok().map(IpAddr::V6);
    }
    host.parse().ok()
}

fn world_path(
    root: &Path,
    options: &Options<'_>,
    world: &str,
    contract: LaunchContract,
) -> Option<(PathBuf, Option<PathBuf>)> {
    let (path, config) = if contract == LaunchContract::ConventionalVanilla {
        (PathBuf::new(), None)
    } else if let Some(universe) = options.universe {
        (relative(universe, true)?, None)
    } else {
        let bukkit = relative(options.bukkit.unwrap_or("bukkit.yml"), false)?;
        let contents = read_optional(root, &bukkit).ok()?;
        match &contents {
            Some(bytes) => (relative(&world_container(bytes)?, true)?, Some(bukkit)),
            None => (PathBuf::new(), None),
        }
    };
    if contract == LaunchContract::ConventionalBukkit && !path.as_os_str().is_empty() {
        return None;
    }
    Some((path.join(relative(world, false)?), config))
}

fn relative(value: &str, allow_current: bool) -> Option<PathBuf> {
    if value.is_empty() || value.len() > MAX_PATH_BYTES || value.chars().any(char::is_control) {
        return None;
    }
    let mut result = PathBuf::new();
    for (index, component) in Path::new(value).components().enumerate() {
        if index == MAX_PATH_COMPONENTS {
            return None;
        }
        match component {
            Component::Normal(name) => result.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (allow_current || !result.as_os_str().is_empty()).then_some(result)
}

fn read_optional(root: &Path, relative: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match safe_open::open_regular_file(root, relative) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let before = file.metadata()?;
    let mut data = Vec::new();
    (&file).take(MAX_CONFIG_BYTES + 1).read_to_end(&mut data)?;
    let after = file.metadata()?;
    if data.len() as u64 > MAX_CONFIG_BYTES
        || before.len() != after.len()
        || before.modified()? != after.modified()?
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(Some(data))
}

fn world_container(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    let mut loader = YamlLoader::<Yaml>::default();
    let mut depth = 0;
    for (index, event) in Parser::new_from_str(text).enumerate() {
        let (event, span) = event.ok()?;
        if index >= MAX_YAML_EVENTS {
            return None;
        }
        match &event {
            Event::MappingStart(0, None) | Event::SequenceStart(0, None) => {
                depth += 1;
                if depth > MAX_YAML_DEPTH {
                    return None;
                }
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
    match loader.into_documents().as_slice() {
        [] => Some(".".to_owned()),
        [Yaml::Mapping(document)] => {
            // Bukkit разделяет путь точками, поэтому плоские или смешанные
            // записи рядом с вложенной секцией могли бы её переопределить.
            if document
                .keys()
                .any(|key| key.as_str().is_none_or(|key| key.starts_with("settings.")))
            {
                return None;
            }
            let Some(settings) = named(document, "settings")? else {
                return Some(".".to_owned());
            };
            let mapping = settings.as_mapping()?;
            named(mapping, "world-container")?.map_or_else(
                || Some(".".to_owned()),
                |value| {
                    let value = value.as_str()?;
                    // SnakeYAML и Saphyr могут по-разному трактовать
                    // скаляры YAML 1.1 и числовые/булевы пути. Не гадаем.
                    (!matches!(
                        value.to_ascii_lowercase().as_str(),
                        "y" | "yes" | "n" | "no" | "on" | "off"
                    ))
                    .then(|| value.to_owned())
                },
            )
        }
        _ => None,
    }
}

fn named<'a, 's>(mapping: &'a Mapping<'s>, key: &str) -> Option<Option<&'a Yaml<'s>>> {
    let mut values = mapping
        .iter()
        .filter_map(|(name, value)| (name.as_str() == Some(key)).then_some(value));
    let first = values.next();
    values.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(options: &[&str]) -> Vec<String> {
        options.iter().map(|option| (*option).to_owned()).collect()
    }

    #[test]
    fn cli_overrides_properties_and_bukkit_world_container() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(
            root.join("custom.properties"),
            b"server-ip=127.0.0.1\nserver-port=21000\nlevel-name=spawn",
        )
        .unwrap();
        std::fs::write(
            root.join("custom.yml"),
            b"settings:\n  world-container: worlds\n",
        )
        .unwrap();
        let result = Settings::read(
            &root,
            &args(&[
                "--config=custom.properties",
                "-b",
                "custom.yml",
                "--port",
                "24444",
                "--level-name=other",
            ]),
            LaunchContract::VerifiedPaper,
        )
        .unwrap();
        assert_eq!(result.config, Some("custom.properties".into()));
        assert_eq!(
            result.address,
            Some((Address::Ip("127.0.0.1".parse().unwrap()), 24444))
        );
        assert_eq!(result.world, Some("worlds/other".into()));
        assert_eq!(result.world_config, Some("custom.yml".into()));
        let result = Settings::read(
            &root,
            &args(&[
                "-c",
                "custom.properties",
                "-W",
                "./custom-worlds",
                "--host",
                "unix:ipc",
                "--port",
                "0",
            ]),
            LaunchContract::VerifiedPaper,
        )
        .unwrap();
        assert_eq!(result.address, None);
        assert_eq!(result.world, Some("custom-worlds/spawn".into()));
    }

    #[test]
    fn conventional_profiles_do_not_assume_new_paper_overrides_or_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(
            root.join("server.properties"),
            b"server-port=25560\nlevel-name=spawn",
        )
        .unwrap();
        std::fs::write(
            root.join("bukkit.yml"),
            b"settings:\n  world-container: other\n",
        )
        .unwrap();
        let vanilla = Settings::read(&root, &[], LaunchContract::ConventionalVanilla).unwrap();
        assert_eq!(vanilla.world.as_deref(), Some(Path::new("spawn")));
        let bukkit = Settings::read(&root, &[], LaunchContract::ConventionalBukkit).unwrap();
        assert_eq!(bukkit.world, None);
        assert_eq!(bukkit.address, Some((Address::Any, 25560)));
        assert!(
            Settings::read(
                &root,
                &args(&["--world=other"]),
                LaunchContract::ConventionalBukkit
            )
            .is_none()
        );
        std::fs::write(
            root.join("server.properties"),
            "server-port=25560\nlevel-name=мир",
        )
        .unwrap();
        let old = Settings::read(&root, &[], LaunchContract::ConventionalVanilla).unwrap();
        assert_eq!(old.world, None);
        assert_eq!(old.address, Some((Address::Any, 25560)));
    }

    #[test]
    fn unsupported_paths_options_and_yaml_do_not_guess_conflicts() {
        assert!(Options::parse(&args(&["--initSettings"])).is_none());
        assert!(Options::parse(&args(&["--world", "--host", "127.0.0.1"])).is_none());
        assert!(Options::parse(&args(&["-p", "24444", "--port", "25565"])).is_none());
        assert!(host_address("localhost").is_none());
        assert!(host_address("[127.0.0.1]").is_none());
        assert_eq!(
            host_address("[::1]"),
            Some(std::net::Ipv6Addr::LOCALHOST.into())
        );
        assert!(relative("../other", true).is_none());
        assert!(relative("/other", false).is_none());
        assert!(world_container(b"settings.world-container: worlds\n").is_none());
        assert!(world_container(b"settings: &a\n  world-container: worlds\nother: *a\n").is_none());
    }
}
