import su.nnedition.msstudio.extensions.CatalogSource;
import su.nnedition.msstudio.extensions.Config;
import su.nnedition.msstudio.extensions.Extension;
import su.nnedition.msstudio.extensions.Section;
import java.nio.file.Paths;

/** Вымышленный конфиг: справочники ключей и значений без встроенных списков. */
public final class CatalogExampleExtension {
    public static void main(String[] args) throws Exception {
        Config config = new Config("plugins/ExamplePlugin/catalogs.yml");
        config.section("materials").suggestKeys(CatalogSource.BUKKIT_MATERIALS, true);
        config.section("sound_events").suggestKeys(CatalogSource.MINECRAFT_SOUNDS);
        config.section("bukkit_sounds").suggestKeys(CatalogSource.BUKKIT_SOUNDS);
        config.section("particles").suggestKeys(CatalogSource.BUKKIT_PARTICLES);
        config.section("effects").suggestKeys(CatalogSource.BUKKIT_POTION_EFFECTS);

        Section settings = config.section("settings");
        settings.stringKey("material").autocomplete(CatalogSource.BUKKIT_MATERIALS);
        settings.stringKey("sound_event").autocomplete(CatalogSource.MINECRAFT_SOUNDS);
        settings.stringKey("bukkit_sound").autocomplete(CatalogSource.BUKKIT_SOUNDS);
        settings.stringKey("particle").autocomplete(CatalogSource.BUKKIT_PARTICLES);
        settings.stringKey("effect").autocomplete(CatalogSource.BUKKIT_POTION_EFFECTS);
        settings.stringKey("mode").autocomplete("fast", "careful");
        new Extension("org.example.catalogs", config).write(Paths.get(args[0]));
    }
}
