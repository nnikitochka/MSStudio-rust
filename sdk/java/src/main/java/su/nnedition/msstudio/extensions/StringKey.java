package su.nnedition.msstudio.extensions;

import java.util.Arrays;

public final class StringKey extends Element<StringKey> {
    StringKey(Section parent, String name) {
        super(parent, name, Constraint.simple(Constraint.Type.STRING));
    }

    /** Ограничение значений независимо от явно выбранного автодополнения. */
    public StringKey oneOf(String... values) {
        if (valueCatalog() != null) {
            throw configuration().error(path(), "Clear catalog autocomplete before declaring oneOf");
        }
        configureConstraint(() -> Constraint.oneOf(Arrays.asList(values), constraint().ignoreCase()));
        return this;
    }

    public StringKey ignoreCase(boolean ignoreCase) {
        if (constraint().type() != Constraint.Type.ONE_OF) {
            throw configuration().error(path(), "Case policy requires allowed values");
        }
        configureConstraint(() -> Constraint.oneOf(constraint().values(), ignoreCase));
        return this;
    }

    public StringKey autocomplete(String... values) {
        setSuggestions(Arrays.asList(values));
        return this;
    }
    /** Подсказки из фактического справочника заменяют статические варианты. */
    public StringKey autocomplete(CatalogSource source) {
        setCatalogSuggestions(catalogCompletion(source, null));
        return this;
    }

    /** Опциональный начальный регистр только для материалов. */
    public StringKey autocomplete(CatalogSource source, boolean lowercase) {
        setCatalogSuggestions(catalogCompletion(source, lowercase));
        return this;
    }

    @Override
    StringKey self() {
        return this;
    }

}
