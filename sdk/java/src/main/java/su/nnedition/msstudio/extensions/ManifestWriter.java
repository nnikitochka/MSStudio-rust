package su.nnedition.msstudio.extensions;

import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import java.nio.charset.StandardCharsets;
import java.util.List;

/** Единственный внутренний компилятор дерева в декларативный формат v1. */
final class ManifestWriter {
    private ManifestWriter() {
    }

    static byte[] encode(String id, Config config) {
        if (config.rules().isEmpty() && config.keyCompletions().isEmpty() && config.valueCompletions().isEmpty()) {
            throw config.error(config.path(), "Extension has no rules or completions");
        }
        JsonObject manifest = new JsonObject();
        manifest.addProperty("api_version", 1);
        manifest.addProperty("id", id);
        manifest.add("file", strings(config.getFileComponents()));
        JsonArray rules = new JsonArray();
        for (Element<?> element : config.rules()) {
            JsonObject rule = new JsonObject();
            rule.add("path", strings(element.path()));
            rule.add("constraint", constraint(element.constraint()));
            if (element.isRequired()) {
                rule.addProperty("required", true);
            }
            rules.add(rule);
        }
        manifest.add("rules", rules);
        if (!config.keyCompletions().isEmpty()) {
            JsonArray completions = new JsonArray();
            for (Section section : config.keyCompletions()) {
                JsonObject completion = new JsonObject();
                completion.add("path", strings(section.path()));
                catalog(completion, section.keyCatalog());
                completions.add(completion);
            }
            manifest.add("key_completions", completions);
        }
        if (!config.valueCompletions().isEmpty()) {
            JsonArray completions = new JsonArray();
            for (Element<?> element : config.valueCompletions()) {
                element.verifySuggestions();
                JsonObject completion = new JsonObject();
                completion.add("path", strings(element.path()));
                if (element.valueCatalog() != null) {
                    catalog(completion, element.valueCatalog());
                } else {
                    JsonArray values = new JsonArray();
                    for (Object value : element.suggestions()) {
                        if (value instanceof Boolean) {
                            values.add((Boolean) value);
                        } else if (value instanceof Number) {
                            values.add((Number) value);
                        } else {
                            values.add((String) value);
                        }
                    }
                    completion.add("values", values);
                }
                completions.add(completion);
            }
            manifest.add("value_completions", completions);
        }
        byte[] bytes = (new GsonBuilder().setPrettyPrinting().create().toJson(manifest) + "\n")
            .getBytes(StandardCharsets.UTF_8);
        if (bytes.length > SchemaLimits.MAX_MANIFEST_BYTES) {
            throw config.error(config.path(), "Manifest exceeds 65536 UTF-8 bytes");
        }
        return bytes;
    }

    private static void catalog(JsonObject target, CatalogCompletion completion) {
        target.addProperty("source", completion.source().wireName());
        if (completion.source() == CatalogSource.BUKKIT_MATERIALS) {
            target.addProperty("lowercase", completion.lowercase());
        }
    }

    private static JsonObject constraint(Constraint constraint) {
        JsonObject result = new JsonObject();
        result.addProperty("type", constraint.type().wireName());
        switch (constraint.type()) {
            case INTEGER:
            case NUMBER:
                result.addProperty("min", constraint.min());
                result.addProperty("max", constraint.max());
                break;
            case ONE_OF:
                result.add("values", strings(constraint.values()));
                result.addProperty("ignore_case", constraint.ignoreCase());
                break;
            default:
                break;
        }
        return result;
    }

    private static JsonArray strings(List<String> strings) {
        JsonArray result = new JsonArray();
        for (String value : strings) {
            result.add(value);
        }
        return result;
    }
}
