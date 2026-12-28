import su.nnedition.msstudio.extensions.Config;
import su.nnedition.msstudio.extensions.Extension;
import su.nnedition.msstudio.extensions.Section;
import java.nio.file.Paths;

/** Вымышленный YAML: условно обязательные поля и явные подсказки каждого типа. */
public final class NestedExampleExtension {
    enum Mode {
        FAST, CAREFUL
    }

    public static void main(String[] args) throws Exception {
        Config config = new Config("plugins/ExamplePlugin/items.yml");
        Section items = config.section("items").required().materialKeys(true);
        Section item = items.eachSection();
        Section attribute = item.section("attribute").optional();
        attribute.intKey("amount").required().range(1, 64).autocomplete(1, 16, 64);
        attribute.booleanKey("enabled").required().autocomplete(true, false);
        item.longKey("ticks").range(0L, Long.MAX_VALUE).autocomplete(0L, Long.MAX_VALUE);
        item.floatKey("ratio").range(0.1f, 1.0f).autocomplete(0.1f, 0.5f, 1.0f);
        item.doubleKey("scale").range(-10.0, 10.0).autocomplete(-1.25, 0.0, 10.0);
        item.stringKey("description").autocomplete("true", "a: b", "#", "O'Reilly", "", "Пример");
        item.enumKey("mode", Mode.class).ignoreCase(true).autocomplete(Mode.FAST, Mode.CAREFUL);
        item.listKey("labels");
        new Extension("org.example.nested", config).write(Paths.get(args[0]));
    }
}
