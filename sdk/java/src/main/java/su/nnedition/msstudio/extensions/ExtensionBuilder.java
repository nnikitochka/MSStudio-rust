package su.nnedition.msstudio.extensions;

import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.List;
import java.util.Objects;

/** Строит декларативный манифест API v1. Ничего не выполняет внутри IDE. */
public final class ExtensionBuilder {
    private final JsonObject manifest = new JsonObject();
    private final JsonArray rules = new JsonArray();
    private final JsonArray keyCompletions = new JsonArray();

    public ExtensionBuilder(String id, String... relativeFile) {
        manifest.addProperty("api_version", 1);
        manifest.addProperty("id", Objects.requireNonNull(id));
        manifest.add("file", strings(Arrays.asList(relativeFile)));
        manifest.add("rules", rules);
    }

    public ExtensionBuilder integer(long min, long max, String... path) {
        if (min > max) {
            throw new IllegalArgumentException("min > max");
        }
        JsonObject constraint = type("integer");
        constraint.addProperty("min", min);
        constraint.addProperty("max", max);
        return add(constraint, path);
    }

    public ExtensionBuilder number(double min, double max, String... path) {
        if (!Double.isFinite(min) || !Double.isFinite(max) || min > max) {
            throw new IllegalArgumentException("Invalid numeric bounds");
        }
        JsonObject constraint = type("number");
        constraint.addProperty("min", min);
        constraint.addProperty("max", max);
        return add(constraint, path);
    }

    public ExtensionBuilder bool(String... path) {
        return add(type("boolean"), path);
    }

    public ExtensionBuilder string(String... path) {
        return add(type("string"), path);
    }

    public ExtensionBuilder mapping(String... path) {
        return add(type("mapping"), path);
    }

    public ExtensionBuilder sequence(String... path) {
        return add(type("sequence"), path);
    }

    public ExtensionBuilder oneOf(List<String> values, boolean ignoreCase, String... path) {
        JsonObject constraint = type("one_of");
        constraint.add("values", strings(values));
        constraint.addProperty("ignore_case", ignoreCase);
        return add(constraint, path);
    }

    /**
     * Подсказывает имена Bukkit Material для ключей указанного YAML mapping.
     * lowercase задаёт регистр по умолчанию, пока в префиксе нет ASCII-букв.
     */
    public ExtensionBuilder materialKeys(boolean lowercase, String... mappingPath) {
        JsonObject completion = new JsonObject();
        completion.add("path", strings(Arrays.asList(mappingPath)));
        completion.addProperty("source", "bukkit_materials");
        completion.addProperty("lowercase", lowercase);
        if (keyCompletions.size() == 0) {
            manifest.add("key_completions", keyCompletions);
        }
        keyCompletions.add(completion);
        return this;
    }

    public void write(Path destination) throws IOException {
        Path parent = destination.getParent();
        if (parent != null) {
            Files.createDirectories(parent);
        }

        String json = new GsonBuilder().setPrettyPrinting().create().toJson(manifest) + "\n";
        Files.write(destination, json.getBytes(StandardCharsets.UTF_8));
    }

    private ExtensionBuilder add(JsonObject constraint, String[] path) {
        if (path.length == 0) {
            throw new IllegalArgumentException("Empty configuration path");
        }
        JsonObject rule = new JsonObject();
        rule.add("path", strings(Arrays.asList(path)));
        rule.add("constraint", constraint);
        rules.add(rule);
        return this;
    }

    private static JsonObject type(String name) {
        JsonObject constraint = new JsonObject();
        constraint.addProperty("type", name);
        return constraint;
    }

    private static JsonArray strings(List<String> entries) {
        JsonArray array = new JsonArray();
        for (String value : entries) {
            array.add(Objects.requireNonNull(value));
        }
        return array;
    }
}
