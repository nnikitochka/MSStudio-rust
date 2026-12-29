package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

/** Имена констант enum, а не toString() или числовые ordinal. */
public final class EnumKey<E extends Enum<E>> extends Element<EnumKey<E>> {
    private final Class<E> type;

    EnumKey(Section parent, String name, Class<E> type) {
        super(parent, name, Constraint.oneOf(names(type), false));
        this.type = type;
    }

    public EnumKey<E> ignoreCase(boolean ignoreCase) {
        configureConstraint(() -> Constraint.oneOf(constraint().values(), ignoreCase));
        return this;
    }

    @SafeVarargs
    public final EnumKey<E> autocomplete(E... values) {
        List<String> copied = new ArrayList<>(values.length);
        for (E value : values) {
            if (Objects.requireNonNull(value).getDeclaringClass() != type) {
                throw configuration().error(path(), "Autocomplete enum must have the declared type");
            }
            copied.add(value.name());
        }
        setSuggestions(copied);
        return this;
    }

    private static <E extends Enum<E>> List<String> names(Class<E> type) {
        E[] constants = Objects.requireNonNull(type, "Enum type").getEnumConstants();
        if (constants == null) {
            throw new IllegalArgumentException("Expected an enum type");
        }
        List<String> names = new ArrayList<>(constants.length);
        for (E constant : constants) {
            names.add(constant.name());
        }
        return names;
    }
    @Override
    EnumKey<E> self() {
        return this;
    }

}
