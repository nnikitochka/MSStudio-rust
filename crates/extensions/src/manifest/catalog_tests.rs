use super::*;
use serde_json::{Value, json};

fn descriptor() -> Value {
    json!({
        "api_version":1,"id":"test.catalog","file":["plugins","Example","config.yml"],
        "rules":[
            {"path":["rows","*","name"],"constraint":{"type":"string"}},
            {"path":["rows","exact","name"],"constraint":{"type":"one_of","values":["DIAMOND","stone"]}},
            {"path":["rows","*","kind"],"constraint":{"type":"string"}},
            {"path":["rows","*","count"],"constraint":{"type":"integer","min":0,"max":10}}
        ],
        "key_completions":[{"path":["sounds"],"source":"minecraft_sounds"}],
        "value_completions":[{"path":["rows","*","name"],"source":"bukkit_materials","lowercase":true},
            {"path":["rows","*","kind"],"values":["static"]}]
    })
}
fn parse(value: &Value) -> Result<Manifest, &'static str> {
    Manifest::parse(&serde_json::to_vec(value).unwrap())
}
fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

#[test]
fn exact_dynamic_sources_and_static_value_precedence() {
    for (wire, expected) in [
        ("bukkit_materials", CatalogSource::BukkitMaterials),
        ("minecraft_sounds", CatalogSource::MinecraftSounds),
        ("bukkit_sounds", CatalogSource::BukkitSounds),
        ("bukkit_particles", CatalogSource::BukkitParticles),
        ("bukkit_potion_effects", CatalogSource::BukkitPotionEffects),
    ] {
        let mut d = descriptor();
        d["key_completions"][0]["source"] = json!(wire);
        d["value_completions"][0]["source"] = json!(wire);
        d["value_completions"][0]
            .as_object_mut()
            .unwrap()
            .remove("lowercase");
        let m = parse(&d).unwrap();
        assert_eq!(
            m.key_completion(&path(&["sounds"])).unwrap().source(),
            expected
        );
        let ValueSuggestions::Catalog { source, filter, .. } = m
            .value_completion(&path(&["rows", "exact", "name"]))
            .unwrap()
        else {
            panic!("dynamic")
        };
        assert_eq!(source, expected);
        assert!(filter.accepts("DIAMOND") && filter.accepts("stone"));
        assert!(!filter.accepts("diamond") && !filter.accepts("STONE"));
        assert!(m.has_catalog_sources() && m.has_catalog_source(expected));
        assert_eq!(
            m.value_suggestions(&path(&["rows", "first", "kind"]))
                .unwrap()[0]
                .display(),
            "static"
        );
    }
}

#[test]
fn rejects_mixed_unknown_and_non_string_dynamic_records() {
    for wrong in [
        json!({"path":["rows","*","name"],"source":"arbitrary"}),
        json!({"path":["rows","*","name"],"source":"minecraft_sounds","lowercase":true}),
        json!({"path":["rows","*","name"],"source":"minecraft_sounds","lowercase":false}),
        json!({"path":["rows","*","name"],"source":"bukkit_materials","lowercase":null}),
        json!({"path":["rows","*","name"],"source":"bukkit_materials","values":["DIAMOND"]}),
        json!({"path":["rows","*","count"],"source":"minecraft_sounds"}),
        json!({"path":["rows","exact","name"],"source":"bukkit_materials"}),
    ] {
        let mut d = descriptor();
        d["value_completions"][0] = wrong;
        assert!(parse(&d).is_err(), "{d}");
    }
    let mut d = descriptor();
    d["key_completions"][0]["lowercase"] = json!(true);
    assert!(parse(&d).is_err());
}

#[test]
fn catalog_key_and_value_remain_yaml_strings() {
    use saphyr::{LoadableYamlNode, Yaml};
    for name in [
        "minecraft:entity.generic.eat",
        "minecraft:entity/foo.bar",
        "STONE",
        "TRUE",
        "NULL",
        "123",
    ] {
        let key = catalog_string_literal(name, false);
        let value = catalog_string_literal(name, true);
        let source = format!("{key}: {value}");
        let docs = Yaml::load_from_str(&source).unwrap();
        assert_eq!(docs[0][name].as_str(), Some(name));
    }
}
