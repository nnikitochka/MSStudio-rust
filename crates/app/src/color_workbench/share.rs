use serde_json::{Map, Value};

use super::*;

const BIRD: &str = "https://www.birdflop.com/resources/rgb/";
const ADVENTURE: &str = "https://webui.advntr.dev/";
const MAX_LINK: usize = 96 * 1024;

pub(super) enum Imported {
    Gradient(Box<GradientSettings>, Source),
    Mini {
        source: String,
        scene: Scene,
        backdrop: Backdrop,
        placeholders: Vec<Placeholder>,
    },
}

fn encode(out: &mut String, text: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for ch in text.bytes() {
        if ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(ch));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(ch >> 4)]));
            out.push(char::from(HEX[usize::from(ch & 15)]));
        }
    }
}

fn decode(value: &str) -> Option<String> {
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(ch) = bytes.next() {
        out.push(match ch {
            b'%' => {
                (char::from(bytes.next()?).to_digit(16)? * 16
                    + char::from(bytes.next()?).to_digit(16)?) as u8
            }
            b'+' => b' ',
            v => v,
        });
    }
    String::from_utf8(out).ok()
}

fn append(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push('=');
    encode(out, value);
}

fn scene_name(scene: Scene) -> &'static str {
    match scene {
        Scene::ChatOpen => "chat_open",
        Scene::Hologram => "hologram",
        Scene::ServerList => "server_list",
        Scene::Lore => "lore",
        _ => "chat_closed",
    }
}

fn bg_name(bg: Backdrop) -> &'static str {
    match bg {
        Backdrop::Grass => "grass",
        Backdrop::Stone => "stone",
        Backdrop::Desert => "desert",
        Backdrop::Water => "water",
    }
}

pub(super) fn gradient(settings: &GradientSettings, source: &Source) -> Option<String> {
    let value = preset::birdflop_export(settings, source);
    let mut out = format!("{BIRD}?");
    for (index, (name, value)) in value.as_object()?.iter().enumerate() {
        if index != 0 {
            out.push('&');
        }
        if let Some(v) = value.as_str() {
            append(&mut out, name, v);
        } else {
            append(&mut out, name, &value.to_string());
        }
        if out.len() > MAX_LINK {
            return None;
        }
    }
    Some(out)
}

pub(super) fn minimessage(
    source: &str,
    scene: Scene,
    backdrop: Backdrop,
    placeholders: &[Placeholder],
) -> Option<String> {
    let mut out = format!("{ADVENTURE}?mode={}&", scene_name(scene));
    append(&mut out, "input", source);
    if scene != Scene::ServerList {
        out.push('&');
        append(&mut out, "bg", bg_name(backdrop));
    }
    if !placeholders.is_empty() {
        let map: Map<_, _> = placeholders
            .iter()
            .map(|v| (v.name.clone(), Value::String(v.value.clone())))
            .collect();
        out.push('&');
        append(&mut out, "st", &Value::Object(map).to_string());
    }
    (out.len() <= MAX_LINK).then_some(out)
}

pub(super) fn parse(address: &str) -> Option<Imported> {
    let address = address.trim();
    if address.len() > MAX_LINK {
        return None;
    }
    let (domain, query) = address.split_once('?')?;
    let birdflop = matches!(
        domain,
        BIRD | "https://birdflop.com/resources/rgb/"
            | "https://birdflop.com/resources/rgb"
            | "https://www.birdflop.com/resources/rgb"
    );
    if (!birdflop && !matches!(domain, ADVENTURE | "https://webui.advntr.dev"))
        || query.contains('#')
        || query.as_bytes().iter().filter(|&&b| b == b'&').count() >= 50
    {
        return None;
    }
    let mut params = Map::new();
    for raw in query.split('&').filter(|part| !part.is_empty()) {
        let (field, value) = raw.split_once('=')?;
        if field.len() > 40 || params.contains_key(field) {
            return None;
        }
        let decoded = decode(value)?;
        let value = if birdflop
            && matches!(
                field,
                "colors" | "colorFormat" | "formatting" | "baseFormatting" | "shadowColors"
            ) {
            serde_json::from_str(&decoded).ok()?
        } else {
            Value::String(decoded)
        };
        params.insert(field.to_owned(), value);
    }
    if birdflop {
        params.entry("version").or_insert(Value::from(5));
        let (settings, data) = preset::birdflop_import(&Value::Object(params))?;
        return Some(Imported::Gradient(Box::new(settings), data));
    }
    let source = params.get("input")?.as_str()?.to_owned();
    if !valid_source(&source) {
        return None;
    }
    let scene = [
        Scene::ChatClosed,
        Scene::ChatOpen,
        Scene::Hologram,
        Scene::ServerList,
        Scene::Lore,
    ]
    .into_iter()
    .find(|&v| {
        scene_name(v)
            == params
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("chat_closed")
    })?;
    let bg = params.get("bg").and_then(Value::as_str).unwrap_or("grass");
    let backdrop = Backdrop::ALL.into_iter().find(|&v| bg_name(v) == bg)?;
    let mut placeholders = Vec::new();
    if let Some(rows) = params.get("st") {
        let map = serde_json::from_str::<Map<String, Value>>(rows.as_str()?).ok()?;
        if map.len() > MAX_PLACEHOLDERS {
            return None;
        }
        for (name, value) in map {
            let entry = Placeholder {
                name,
                value: value.as_str()?.into(),
            };
            if !entry.valid() {
                return None;
            }
            placeholders.push(entry);
        }
    }
    Some(Imported::Mini {
        source,
        scene,
        backdrop,
        placeholders,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_links_roundtrip_and_reject_unknown_tls_hosts() {
        let src = "<gold>Вау 😀\n+&</gold>";
        let p = vec![Placeholder {
            name: "test".into(),
            value: "<red>🎉".into(),
        }];
        let url = minimessage(src, Scene::ChatClosed, Backdrop::Water, &p).unwrap();
        let Some(Imported::Mini {
            source,
            scene,
            backdrop,
            placeholders,
        }) = parse(&url)
        else {
            panic!("невалидная форма ссылки")
        };
        assert_eq!(
            (source.as_str(), scene, backdrop, placeholders),
            (src, Scene::ChatClosed, Backdrop::Water, p)
        );
        assert!(parse(&url.replace("webui.advntr.dev", "local.example")).is_none());
    }
}
