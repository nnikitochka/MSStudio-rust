package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Objects;

/** Описание одного YAML-файла относительно корня сборки. */
public final class Config extends Section {
    private final List<String> file;
    private final List<Element<?>> rules = new ArrayList<>();
    private final List<Section> materialCompletions = new ArrayList<>();
    private final List<Element<?>> valueCompletions = new ArrayList<>();
    private String extensionId;

    /** Путь с обычными разделителями '/', без абсолютных путей или '..'. */
    public Config(String relativeFile) {
        this(Arrays.asList(Objects.requireNonNull(relativeFile, "Config file").split("/", -1)));
    }

    /** Отдельные компоненты относительного пути. */
    public Config(String... relativeFile) {
        this(Arrays.asList(relativeFile));
    }

    private Config(List<String> components) {
        super(null, null, false);
        file = SchemaLimits.fileComponents(components);
    }

    public List<String> getFileComponents() {
        return file;
    }

    void claim(String id) {
        if (extensionId != null) {
            throw error(path(), "Config already belongs to extension " + extensionId);
        }
        extensionId = id;
    }

    void declareRule(Element<?> element) {
        if (rules.size() >= SchemaLimits.MAX_RULES) {
            throw error(element.path(), "Maximum 128 validation rules");
        }
        rules.add(element);
    }

    void declareMaterialCompletion(Section section) {
        if (materialCompletions.contains(section)) {
            return;
        }
        if (materialCompletions.size() >= SchemaLimits.MAX_RULES) {
            throw error(section.path(), "Maximum 128 material completions");
        }
        materialCompletions.add(section);
    }

    void setValueCompletion(Element<?> element, boolean present) {
        if (!present) {
            valueCompletions.remove(element);
        } else if (!valueCompletions.contains(element)) {
            if (valueCompletions.size() >= SchemaLimits.MAX_RULES) {
                throw error(element.path(), "Maximum 128 value completions");
            }
            valueCompletions.add(element);
        }
    }

    List<Element<?>> rules() {
        return rules;
    }

    List<Section> materialCompletions() {
        return materialCompletions;
    }

    List<Element<?>> valueCompletions() {
        return valueCompletions;
    }

    IllegalArgumentException error(List<String> path, String message) {
        String owner = extensionId == null ? "Config" : "Extension " + extensionId;
        return new IllegalArgumentException(owner + " (" + String.join("/", file) + ") at " + path + ": " + message);
    }
}
