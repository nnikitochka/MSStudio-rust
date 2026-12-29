package su.nnedition.msstudio.extensions;

import java.util.Objects;

/** Одно назначение источника; регистр настраивается только для материалов. */
final class CatalogCompletion {
    private final CatalogSource source;
    private final boolean lowercase;

    private CatalogCompletion(CatalogSource source, boolean lowercase) {
        this.source = source;
        this.lowercase = lowercase;
    }

    static CatalogCompletion of(CatalogSource source, Boolean lowercase) {
        Objects.requireNonNull(source, "Catalog source");
        if (lowercase != null && source != CatalogSource.BUKKIT_MATERIALS) {
            throw new IllegalArgumentException("Only the materials catalog supports a case setting");
        }
        return new CatalogCompletion(source, Boolean.TRUE.equals(lowercase));
    }

    CatalogSource source() {
        return source;
    }

    boolean lowercase() {
        return lowercase;
    }
}
