import su.nnedition.msstudio.extensions.Config;
import su.nnedition.msstudio.extensions.Extension;
import su.nnedition.msstudio.extensions.Section;
import java.nio.file.Paths;

/** Синтетический пример, не связанный с каким-либо реальным плагином. */
public final class ExampleExtension {
    public static void main(String[] args) throws Exception {
        Config config = new Config("plugins/ExamplePlugin/config.yml");
        Section groups = config.section("groups");
        Section defaults = config.section("defaults");
        Section group = groups.eachSection();
        group.intKey("max_connections").range(1, 50);
        group.doubleKey("ratio").range(0.0, 100.0);
        group.booleanKey("enabled");
        group.stringKey("mode").oneOf("fast", "careful").ignoreCase(true);
        group.listKey("labels");
        group.stringKey("description");
        defaults.intKey("max_connections").range(1, 50);
        new Extension("org.example.demo", config).write(Paths.get(args[0]));
    }
}
