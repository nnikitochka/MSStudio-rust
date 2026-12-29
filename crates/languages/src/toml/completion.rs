//! Материал в простом/кавычечном последнем сегменте ключа TOML.
use crate::material::{MaterialValueContext, quoted_value_context};

pub fn material_value_context(source: &str, caret: usize) -> Option<MaterialValueContext> {
    quoted_value_context(
        source,
        caret,
        b"\"'",
        tree_sitter_toml_ng::LANGUAGE.into(),
        |text, deadline| {
            // Независимый строгий парсер уже проверяет дубликаты, конфликты
            // dotted keys, таблиц и их массивов; одного tolerant CST мало.
            super::lexical::scan(text, deadline).is_ok() && toml_edit::Document::parse(text).is_ok()
        },
        |node, text, _| {
            let Some(pair) = node.parent().filter(|parent| parent.kind() == "pair") else {
                return false;
            };
            let Some(key) = pair
                .named_child(0)
                .filter(|child| matches!(child.kind(), "bare_key" | "quoted_key" | "dotted_key"))
            else {
                return false;
            };
            let Some(raw) = text.get(key.byte_range()).filter(|raw| raw.len() <= 4096) else {
                return false;
            };
            toml_edit::Key::parse(raw).is_ok_and(|path| {
                path.last()
                    .is_some_and(|part| part.get().eq_ignore_ascii_case("material"))
            })
        },
    )
}
