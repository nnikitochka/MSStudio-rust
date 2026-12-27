import su.nnedition.msstudio.extensions.ExtensionBuilder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Arrays;

/** Синтетический пример, не связанный с каким-либо реальным плагином. */
public final class ExampleExtension {
    public static void main(String[] args) throws Exception {
        ExtensionBuilder extension = new ExtensionBuilder("org.example.demo", "plugins", "ExamplePlugin", "config.yml");
        extension.mapping("groups");
        extension.mapping("defaults");
        extension.mapping("groups", "*");
        extension.integer(1, 50, "groups", "*", "max_connections");
        extension.number(0.0, 100.0, "groups", "*", "ratio");
        extension.bool("groups", "*", "enabled");
        extension.oneOf(Arrays.asList("fast", "careful"), true, "groups", "*", "mode");
        extension.sequence("groups", "*", "labels");
        extension.string("groups", "*", "description");
        extension.integer(1, 50, "defaults", "max_connections");
        Path output = Paths.get(args[0]);
        if (output.getParent() != null) {
            Files.createDirectories(output.getParent());
        }
        extension.write(output);
    }
}
