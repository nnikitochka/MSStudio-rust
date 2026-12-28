package su.nnedition.msstudio.extensions;

import java.util.Arrays;

public final class StringKey extends Element<StringKey> {
    StringKey(Section parent, String name) {
        super(parent, name, Constraint.simple(Constraint.Type.STRING));
    }

    /** Ограничение значений независимо от явно выбранного автодополнения. */
    public StringKey oneOf(String... values) {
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
    @Override
    StringKey self() {
        return this;
    }

}
