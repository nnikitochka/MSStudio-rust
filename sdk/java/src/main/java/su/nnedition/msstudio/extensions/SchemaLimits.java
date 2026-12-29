package su.nnedition.msstudio.extensions;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;

/** Ограничения декларативного формата v1 на стороне автора, до упаковки. */
final class SchemaLimits {
    static final int MAX_DEPTH = 16;
    static final int MAX_RULES = 128;
    static final int MAX_CHOICES = 128;
    static final int MAX_MANIFEST_BYTES = 65_536;

    private SchemaLimits() {
    }

    static String id(String id) {
        Objects.requireNonNull(id, "Extension id");
        if (id.isEmpty() || id.length() > 128) {
            throw new IllegalArgumentException("Invalid extension id length");
        }
        for (int i = 0; i < id.length(); i++) {
            char value = id.charAt(i);
            if (!(value >= 'a' && value <= 'z') && !(value >= '0' && value <= '9') && value != '.' && value != '-') {
                throw new IllegalArgumentException("Invalid extension id: " + id);
            }
        }
        return id;
    }

    static List<String> fileComponents(List<String> components) {
        Objects.requireNonNull(components, "Config file path");
        if (components.isEmpty() || components.size() > MAX_DEPTH) {
            throw new IllegalArgumentException("Invalid config file path depth");
        }
        List<String> result = new ArrayList<>(components.size());
        for (String part : components) {
            text(part, 255, false);
            if (part.equals(".") || part.equals("..")) {
                throw new IllegalArgumentException("Config path must be relative to the server root");
            }
            for (int i = 0; i < part.length(); i++) {
                if ("/\\:*?\"<>|".indexOf(part.charAt(i)) >= 0) {
                    throw new IllegalArgumentException("Invalid config file component: " + part);
                }
            }
            result.add(part);
        }
        String filename = result.get(result.size() - 1);
        if (!filename.endsWith(".yml") && !filename.endsWith(".yaml")) {
            throw new IllegalArgumentException("Config must be a YAML file");
        }
        return Collections.unmodifiableList(result);
    }

    static String configKey(String key) {
        return text(key, 256, false);
    }

    static String literalKey(String key) {
        configKey(key);
        if (key.equals("*")) {
            throw new IllegalArgumentException("Use an explicit wildcard key, not the literal '*'");
        }
        return key;
    }

    static String choice(String value) {
        return text(value, 256, true);
    }

    static List<String> choices(List<String> values) {
        Objects.requireNonNull(values, "Allowed values");
        if (values.isEmpty() || values.size() > MAX_CHOICES) {
            throw new IllegalArgumentException("Allowed values must contain 1–128 strings");
        }
        List<String> result = new ArrayList<>(values.size());
        for (String value : values) {
            result.add(choice(value));
        }
        return Collections.unmodifiableList(result);
    }

    private static String text(String value, int maxBytes, boolean emptyAllowed) {
        Objects.requireNonNull(value, "Schema text");
        if ((!emptyAllowed && value.isEmpty()) || value.length() > maxBytes) {
            throw new IllegalArgumentException("Invalid schema text length");
        }
        for (int i = 0; i < value.length(); i++) {
            char character = value.charAt(i);
            if (Character.isISOControl(character)) {
                throw new IllegalArgumentException("Schema text contains a control character");
            }
            if (Character.isHighSurrogate(character)) {
                if (i + 1 == value.length() || !Character.isLowSurrogate(value.charAt(i + 1))) {
                    throw new IllegalArgumentException("Schema text contains invalid Unicode");
                }
                i++;
            } else if (Character.isLowSurrogate(character)) {
                throw new IllegalArgumentException("Schema text contains invalid Unicode");
            }
        }
        if (value.getBytes(StandardCharsets.UTF_8).length > maxBytes) {
            throw new IllegalArgumentException("Schema text exceeds the UTF-8 byte limit: " + maxBytes);
        }
        return value;
    }
}
