//! Общий точный идентификатор ресурса Minecraft для каталога и YAML lookup.
const MAX_ID_BYTES: usize = 192;

fn component_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
}

fn valid_component(text: &str) -> bool {
    !text.is_empty() && text != "." && text != ".." && text.bytes().all(component_byte)
}

fn valid_parts(namespace: &str, path: &str) -> bool {
    valid_component(namespace)
        && path.split('/').all(valid_component)
        && namespace.len() + 1 + path.len() <= MAX_ID_BYTES
}

/// Нормализация исходного имени из официального каталога.
pub fn resource_id(raw: &str) -> Option<String> {
    let (namespace, path) = raw.split_once(':').unwrap_or(("minecraft", raw));
    valid_parts(namespace, path).then(|| format!("{namespace}:{path}"))
}

/// Для уже записанного ключа требуется полное каноническое имя, без догадки
/// о namespace и без создания временной нормализованной строки.
pub fn canonical_resource_id(raw: &str) -> bool {
    raw.split_once(':')
        .is_some_and(|(namespace, path)| valid_parts(namespace, path))
}

/// Незавершённое имя в текущем доказанном токене lookup; допускаются
/// последняя пустая часть пути/двоеточие, но не YAML-разделители.
pub fn resource_id_prefix(raw: &str) -> bool {
    if raw.len() > MAX_ID_BYTES {
        return false;
    }
    let path = if let Some((namespace, path)) = raw.split_once(':') {
        if !valid_component(namespace) {
            return false;
        }
        path
    } else {
        raw
    };
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_some() {
            if !valid_component(part) {
                return false;
            }
        } else if !part.bytes().all(component_byte) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_and_partial_ids_share_exact_lexical_policy() {
        assert_eq!(
            resource_id("entity.generic.eat").as_deref(),
            Some("minecraft:entity.generic.eat")
        );
        assert!(canonical_resource_id("minecraft:entity/foo.bar"));
        for prefix in [
            "",
            "minecraft",
            "minecraft:",
            "minecraft:entity/",
            "minecraft:entity/foo.",
        ] {
            assert!(resource_id_prefix(prefix), "{prefix}");
        }
        for invalid in [
            "minecraft: entity",
            "minecraft::a",
            "../a",
            "minecraft:a//b",
            "minecraft:/a",
            "minecraft:../a",
            "MINECRAFT:a",
        ] {
            assert!(!resource_id_prefix(invalid), "{invalid}");
            assert!(!canonical_resource_id(invalid), "{invalid}");
        }
        assert!(!canonical_resource_id("minecraft:"));
        assert!(!canonical_resource_id("minecraft:a/"));
    }
}
