package su.nnedition.msstudio.extensions;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Objects;

/** Декларативное расширение API v1, собираемое вне IDE. */
public final class Extension {
    private final String id;
    private final Config config;

    public Extension(String id, Config config) {
        this.id = SchemaLimits.id(id);
        this.config = Objects.requireNonNull(config, "Config");
        config.claim(id);
    }

    public String getId() {
        return id;
    }

    public Config getConfig() {
        return config;
    }

    /** Gradle упаковывает этот промежуточный манифест в .msse. */
    public void write(Path destination) throws IOException {
        byte[] manifest = ManifestWriter.encode(id, config);
        Path parent = destination.getParent();
        if (parent != null) {
            Files.createDirectories(parent);
        }
        Files.write(destination, manifest);
    }
}
