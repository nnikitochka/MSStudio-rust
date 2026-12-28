import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import su.nnedition.msstudio.extensions.CatalogSource;
import su.nnedition.msstudio.extensions.Config;
import su.nnedition.msstudio.extensions.Extension;
import su.nnedition.msstudio.extensions.ExtensionBuilder;
import su.nnedition.msstudio.extensions.IntKey;
import su.nnedition.msstudio.extensions.Section;
import su.nnedition.msstudio.extensions.StringKey;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Arrays;

/** Проверки реального публичного API без новой тестовой зависимости. */
public final class ModelChecks {
    enum Mode {
        FAST, CAREFUL;

        @Override
        public String toString() {
            return "different";
        }
    }

    public static void main(String[] args) throws Exception {
        Path output = Paths.get(args[0]);
        Files.createDirectories(output);
        typesAndOwnership(output);
        catalogSources(output);
        legacyCompatibility(output, Paths.get(args[1]));
        rejectedDeclarations(output);
        System.out.println("SDK object model checks passed");
    }

    private static void typesAndOwnership(Path output) throws Exception {
        Config config = new Config("plugins/ExamplePlugin/items.yml");
        Extension extension = new Extension("org.example.typed", config);
        Section items = config.section("items").required().materialKeys(true);
        Section item = items.eachSection();
        Section attribute = item.section("attribute").optional();
        IntKey amount = attribute.intKey("amount").required().range(1, 64).autocomplete(1, 16, 64);
        attribute.booleanKey("enabled").required().autocomplete(true, false);
        item.longKey("ticks").autocomplete(Long.MIN_VALUE, Long.MAX_VALUE);
        item.floatKey("ratio").range(0.1f, 0.5f).autocomplete(0.1f, 0.5f);
        item.doubleKey("scale").range(-2.0, 3.0).autocomplete(-1.25, 3.0);
        item.enumKey("mode", Mode.class).ignoreCase(true).autocomplete(Mode.FAST, Mode.CAREFUL);
        String[] initial = {"true", "a: b", "'", "", "Пример"};
        StringKey description = item.stringKey("description").autocomplete(initial);
        initial[0] = "mutated";
        item.listKey("labels");
        item.stringKey("literal.key").autocomplete("not split");
        require(amount.getParent() == attribute && amount.isRequired() && !attribute.isRequired(), "conditional required child");
        require(amount.getMin() == 1 && amount.getMax() == 64, "typed numeric getters");
        rejected(() -> config.getFileComponents().clear());
        rejected(() -> item.getChildren().clear());
        rejected(() -> new Extension("org.example.other", config));

        Path first = output.resolve("typed.json");
        Path second = output.resolve("typed-again.json");
        extension.write(first);
        extension.write(second);
        require(Arrays.equals(Files.readAllBytes(first), Files.readAllBytes(second)), "deterministic manifest");
        JsonObject manifest = read(first);
        JsonArray rules = manifest.getAsJsonArray("rules");
        require(rules.size() == 12, "each section/key emits exactly one rule, not root");
        require(rule(rules, "items").get("required").getAsBoolean(), "required named mapping");
        require(!rule(rules, "items", "*", "attribute").has("required"), "optional attribute omits flag");
        require(rule(rules, "items", "*", "attribute", "amount").get("required").getAsBoolean(), "required amount");
        require(!rule(rules, "items", "*").has("required"), "wildcard not required");
        rule(rules, "items", "*", "literal.key");
        JsonArray completions = manifest.getAsJsonArray("value_completions");
        require(completions.size() == 8, "only explicit scalar completions");
        JsonArray booleans = values(completions, "items", "*", "attribute", "enabled");
        require(booleans.get(0).getAsJsonPrimitive().isBoolean(), "boolean remains unquoted in JSON");
        JsonArray longs = values(completions, "items", "*", "ticks");
        require(longs.get(0).getAsLong() == Long.MIN_VALUE && longs.get(1).getAsLong() == Long.MAX_VALUE, "integer exact precision");
        JsonArray floats = values(completions, "items", "*", "ratio");
        require(floats.get(0).getAsString().equals("0.1"), "float decimal matches bound");
        JsonArray enums = values(completions, "items", "*", "mode");
        require(enums.get(0).getAsString().equals("FAST"), "enum name not toString");
        JsonArray strings = values(completions, "items", "*", "description");
        require(strings.get(0).getAsJsonPrimitive().isString() && strings.get(0).getAsString().equals("true"), "string typed, defensive copy");
        require(strings.get(3).getAsString().isEmpty(), "empty quoted string supported");
        require(manifest.getAsJsonArray("key_completions").size() == 1, "material source separate");
        description.autocomplete();
        amount.optional();
        extension.write(second);
        JsonObject changed = read(second);
        require(changed.getAsJsonArray("value_completions").size() == 7, "clear explicit autocomplete");
        require(!rule(changed.getAsJsonArray("rules"), "items", "*", "attribute", "amount").has("required"), "optional removes flag");
    }

    private static void catalogSources(Path output) throws Exception {
        CatalogSource[] sources = {
            CatalogSource.BUKKIT_MATERIALS, CatalogSource.MINECRAFT_SOUNDS,
            CatalogSource.BUKKIT_SOUNDS, CatalogSource.BUKKIT_PARTICLES,
            CatalogSource.BUKKIT_POTION_EFFECTS
        };
        String[] names = {
            "bukkit_materials", "minecraft_sounds", "bukkit_sounds", "bukkit_particles", "bukkit_potion_effects"
        };
        Config config = new Config("catalogs.yml");
        Extension extension = new Extension("org.example.catalogs", config);
        Section[] mappings = new Section[sources.length];
        StringKey[] fields = new StringKey[sources.length];
        for (int i = 0; i < sources.length; i++) {
            mappings[i] = config.section("keys" + i).suggestKeys(sources[i]);
            fields[i] = config.stringKey("value" + i).autocomplete(sources[i]);
        }
        mappings[0].materialKeys(true);
        fields[0].autocomplete(CatalogSource.BUKKIT_MATERIALS, true);
        config.suggestKeys(CatalogSource.MINECRAFT_SOUNDS);
        StringKey declared = config.stringKey("static").autocomplete("true", "example");
        Path path = output.resolve("catalogs.json");
        extension.write(path);
        JsonObject manifest = read(path);
        JsonArray keys = manifest.getAsJsonArray("key_completions");
        JsonArray values = manifest.getAsJsonArray("value_completions");
        require(keys.size() == 6 && values.size() == 6, "one assignment per context");
        for (int i = 0; i < sources.length; i++) {
            JsonObject key = rule(keys, "keys" + i);
            JsonObject value = rule(values, "value" + i);
            require(key.get("source").getAsString().equals(names[i]), "correct key source");
            require(value.get("source").getAsString().equals(names[i]) && !value.has("values"), "correct source, no fabricated static values");
            require(key.has("lowercase") == (i == 0) && value.has("lowercase") == (i == 0), "case setting only materials");
            require(rule(manifest.getAsJsonArray("rules"), "value" + i).getAsJsonObject("constraint").get("type").getAsString().equals("string"), "source is not an implicit enum validator");
        }
        require(rule(keys, "keys0").get("lowercase").getAsBoolean() && rule(values, "value0").get("lowercase").getAsBoolean(), "explicit material case fallback");
        require(rule(keys).get("source").getAsString().equals("minecraft_sounds"), "root catalog key source");
        require(!rule(values, "static").has("source") && rule(values, "static").has("values"), "static values remain independent");

        rejected(() -> mappings[1].suggestKeys(CatalogSource.MINECRAFT_SOUNDS, false));
        rejected(() -> fields[1].autocomplete(CatalogSource.BUKKIT_SOUNDS, true));
        rejected(() -> fields[2].oneOf("ONLY"));
        rejected(() -> config.stringKey("enum-like").oneOf("ONLY").autocomplete(CatalogSource.BUKKIT_PARTICLES));
        mappings[0].suggestKeys(CatalogSource.BUKKIT_PARTICLES);
        mappings[2].clearKeySuggestions();
        fields[0].autocomplete("replacement");
        fields[2].autocomplete();
        declared.autocomplete(CatalogSource.BUKKIT_MATERIALS);
        extension.write(path);
        JsonObject changed = read(path);
        keys = changed.getAsJsonArray("key_completions");
        values = changed.getAsJsonArray("value_completions");
        require(keys.size() == 5 && values.size() == 5, "clear removes declaration");
        require(rule(keys, "keys0").get("source").getAsString().equals("bukkit_particles") && !rule(keys, "keys0").has("lowercase"), "source replacement removes old case policy");
        require(!rule(values, "value0").has("source") && rule(values, "value0").getAsJsonArray("values").get(0).getAsString().equals("replacement"), "static replaces source");
        require(rule(values, "static").get("source").getAsString().equals("bukkit_materials") && !rule(values, "static").get("lowercase").getAsBoolean(), "source replaces static with default material uppercase");
        require(!rule(values, "static").has("values"), "mutually exclusive source versus static");
    }

    @SuppressWarnings("deprecation")
    private static void legacyCompatibility(Path output, Path fixture) throws Exception {
        ExtensionBuilder previous = new ExtensionBuilder("org.example.demo", "plugins", "ExamplePlugin", "config.yml");
        previous.mapping("groups").mapping("defaults").mapping("groups", "*")
            .integer(1, 50, "groups", "*", "max_connections")
            .number(0.0, 100.0, "groups", "*", "ratio")
            .bool("groups", "*", "enabled")
            .oneOf(Arrays.asList("fast", "careful"), true, "groups", "*", "mode")
            .sequence("groups", "*", "labels").string("groups", "*", "description")
            .integer(1, 50, "defaults", "max_connections");
        Path path = output.resolve("legacy.json");
        previous.write(path);
        require(Arrays.equals(Files.readAllBytes(path), Files.readAllBytes(fixture)), "legacy wire unchanged");
        new ExtensionBuilder("org.example.sparse", "config.yml")
            .integer(0, 99, "groups", "*", "count")
            .materialKeys(false, "groups", "*", "special")
            .materialKeys(true, "groups", "named", "*")
            .materialKeys(true)
            .write(path);
        JsonObject sparse = read(path);
        require(sparse.getAsJsonArray("rules").size() == 1, "no new implicit parent constraints");
        JsonArray completions = sparse.getAsJsonArray("key_completions");
        require(completions.size() == 3 && !completions.get(0).getAsJsonObject().get("lowercase").getAsBoolean(), "legacy declaration order");
        require(completions.get(2).getAsJsonObject().getAsJsonArray("path").size() == 0, "root key completion");
        require(!sparse.has("value_completions"), "legacy no new optional field");
    }

    private static void rejectedDeclarations(Path output) throws Exception {
        rejected(() -> new Config("/config.yml"));
        rejected(() -> new Config("plugins/../config.yml"));
        rejected(() -> new Config("plugins/config.json"));
        rejected(() -> new Extension("ORG.example", new Config("config.yml")));
        Config config = new Config("config.yml");
        config.section("foo");
        rejected(() -> config.stringKey("foo"));
        rejected(() -> config.section("*"));
        rejected(() -> config.eachSection().required());
        rejected(config::required);
        rejected(() -> config.stringKey("\n"));
        rejected(() -> config.stringKey("\ud800"));
        config.stringKey(repeat("é", 128));
        rejected(() -> config.stringKey(repeat("é", 129)));
        rejected(() -> config.intKey("reverse").range(10, 0));
        rejected(() -> config.floatKey("nan").range(Float.NaN, 1.0f));
        rejected(() -> config.doubleKey("infinite").autocomplete(Double.POSITIVE_INFINITY));
        rejected(() -> config.doubleKey("duplicate").autocomplete(0.0, -0.0));
        rejected(() -> config.booleanKey("same").autocomplete(true, true));
        rejected(() -> config.stringKey("invalid-choice").autocomplete(repeat("é", 129)));
        config.intKey("bad-range").range(1, 2).autocomplete(3);
        Extension invalid = new Extension("org.example.invalid", config);
        Path path = output.resolve("invalid.json");
        byte[] before = {1, 2, 3};
        Files.write(path, before);
        rejected(() -> invalid.write(path));
        require(Arrays.equals(before, Files.readAllBytes(path)), "invalid model cannot truncate existing output");

        Config deep = new Config("config.yml");
        Section section = deep;
        for (int i = 0; i < 16; i++) {
            section = section.section("part" + i);
        }
        final Section last = section;
        rejected(() -> last.booleanKey("tooDeep"));
        Config tooMany = new Config("config.yml");
        for (int i = 0; i < 128; i++) {
            tooMany.booleanKey("key" + i);
        }
        rejected(() -> tooMany.booleanKey("extra"));
        String[] values = new String[129];
        for (int i = 0; i < values.length; i++) {
            values[i] = "value" + i;
        }
        rejected(() -> new Config("config.yml").stringKey("tooManyValues").autocomplete(values));
        Config large = new Config("config.yml");
        for (int i = 0; i < 100; i++) {
            large.stringKey("key" + i).autocomplete(repeat("a", 256), repeat("b", 256), repeat("c", 256));
        }
        rejected(() -> new Extension("org.example.large", large).write(path));
        require(Arrays.equals(before, Files.readAllBytes(path)), "manifest byte budget before output");
    }

    private static String repeat(String value, int count) {
        StringBuilder builder = new StringBuilder();
        for (int i = 0; i < count; i++) {
            builder.append(value);
        }
        return builder.toString();
    }

    private static JsonObject read(Path path) throws Exception {
        return JsonParser.parseString(new String(Files.readAllBytes(path), StandardCharsets.UTF_8)).getAsJsonObject();
    }

    private static JsonObject rule(JsonArray rules, String... path) {
        JsonArray expected = new JsonArray();
        for (String part : path) {
            expected.add(part);
        }
        for (int i = 0; i < rules.size(); i++) {
            JsonObject entry = rules.get(i).getAsJsonObject();
            if (entry.get("path").equals(expected)) {
                return entry;
            }
        }
        throw new AssertionError("Missing path " + expected);
    }

    private static JsonArray values(JsonArray entries, String... path) {
        return rule(entries, path).getAsJsonArray("values");
    }

    private static void require(boolean value, String message) {
        if (!value) {
            throw new AssertionError(message);
        }
    }

    private static void rejected(Check check) throws Exception {
        try {
            check.run();
        } catch (IllegalArgumentException | UnsupportedOperationException exception) {
            return;
        }
        throw new AssertionError("Invalid object model accepted");
    }

    @FunctionalInterface
    private interface Check {
        void run() throws Exception;
    }
}
