package su.nnedition.msstudio.extensions;

import java.io.IOException;
import java.nio.file.Path;
import java.util.List;
import java.util.Objects;

/** @deprecated Для нового кода используйте Config, Section и типизированные узлы. */
@Deprecated
public final class ExtensionBuilder {
    private final Extension extension;
    private final Config config;

    public ExtensionBuilder(String id, String... relativeFile) {
        config = new Config(relativeFile);
        extension = new Extension(id, config);
    }

    public ExtensionBuilder integer(long min, long max, String... path) {
        return add(Constraint.integer(min, max), path);
    }

    public ExtensionBuilder number(double min, double max, String... path) {
        return add(Constraint.number(min, max), path);
    }

    public ExtensionBuilder bool(String... path) {
        return add(Constraint.simple(Constraint.Type.BOOLEAN), path);
    }

    public ExtensionBuilder string(String... path) {
        return add(Constraint.simple(Constraint.Type.STRING), path);
    }

    public ExtensionBuilder mapping(String... path) {
        return add(Constraint.simple(Constraint.Type.MAPPING), path);
    }

    public ExtensionBuilder sequence(String... path) {
        return add(Constraint.simple(Constraint.Type.SEQUENCE), path);
    }

    public ExtensionBuilder oneOf(List<String> values, boolean ignoreCase, String... path) {
        return add(Constraint.oneOf(values, ignoreCase), path);
    }

    public ExtensionBuilder materialKeys(boolean lowercase, String... mappingPath) {
        verifyPath(mappingPath, true);
        Section section = section(mappingPath, mappingPath.length);
        if (section.materialLowercase() != null) {
            throw config.error(section.path(), "Duplicate material completion");
        }
        section.materialKeys(lowercase);
        return this;
    }

    public void write(Path destination) throws IOException {
        extension.write(destination);
    }

    private ExtensionBuilder add(Constraint constraint, String[] path) {
        verifyPath(path, false);
        section(path, path.length - 1).legacyRule(path[path.length - 1], constraint);
        return this;
    }

    private Section section(String[] path, int length) {
        Section section = config;
        for (int i = 0; i < length; i++) {
            section = section.legacySection(path[i]);
        }
        return section;
    }

    private void verifyPath(String[] path, boolean allowRoot) {
        Objects.requireNonNull(path, "Config key path");
        if ((!allowRoot && path.length == 0) || path.length > SchemaLimits.MAX_DEPTH) {
            throw new IllegalArgumentException("Invalid configuration path depth");
        }
        for (String key : path) {
            SchemaLimits.configKey(key);
        }
    }
}
