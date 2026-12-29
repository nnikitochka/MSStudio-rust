package su.nnedition.msstudio.extensions;

/** Источник значений из подтверждённой версии ядра или ресурсов Minecraft. */
public enum CatalogSource {
    BUKKIT_MATERIALS("bukkit_materials"),
    MINECRAFT_SOUNDS("minecraft_sounds"),
    BUKKIT_SOUNDS("bukkit_sounds"),
    BUKKIT_PARTICLES("bukkit_particles"),
    BUKKIT_POTION_EFFECTS("bukkit_potion_effects");

    private final String wireName;

    CatalogSource(String wireName) {
        this.wireName = wireName;
    }

    String wireName() {
        return wireName;
    }
}
