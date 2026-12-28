package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Objects;
import java.util.Set;
import java.util.function.Supplier;

/** Узел конфигурации с единственным неизменяемым родителем. */
public abstract class Element<T extends Element<T>> {
    private final Section parent;
    private final String name;
    private final List<String> path;
    private Constraint constraint;
    private boolean required;
    private List<Object> suggestions = Collections.emptyList();
    private CatalogCompletion valueCatalog;

    Element(Section parent, String name, Constraint constraint) {
        this.parent = parent;
        this.name = name;
        this.constraint = constraint;
        if (parent == null) {
            path = Collections.emptyList();
        } else {
            List<String> parts = new ArrayList<>(parent.path());
            parts.add(SchemaLimits.configKey(name));
            if (parts.size() > SchemaLimits.MAX_DEPTH) {
                throw parent.configuration().error(parts, "Maximum key depth is 16");
            }
            path = Collections.unmodifiableList(parts);
        }
    }

    public final String getName() {
        return name;
    }

    public final Section getParent() {
        return parent;
    }

    /** Обязательность относится к этому ключу, а не к отсутствующим предкам. */
    public final boolean isRequired() {
        return required;
    }

    public final void setRequired(boolean required) {
        if (required && (parent == null || "*".equals(name) || constraint == null)) {
            throw configuration().error(path, "Required must name a concrete key");
        }
        this.required = required;
    }

    public final T required() {
        setRequired(true);
        return self();
    }

    public final T optional() {
        setRequired(false);
        return self();
    }

    abstract T self();

    final List<String> path() {
        return path;
    }

    final Config configuration() {
        return parent == null ? (Config) this : parent.configuration();
    }

    final Constraint constraint() {
        return constraint;
    }

    final void replaceConstraint(Constraint replacement) {
        if (constraint == null) {
            configuration().declareRule(this);
        }
        constraint = Objects.requireNonNull(replacement);
    }

    final void configureConstraint(Supplier<Constraint> factory) {
        Constraint replacement;
        try {
            replacement = factory.get();
        } catch (IllegalArgumentException exception) {
            throw configuration().error(path, exception.getMessage());
        }
        replaceConstraint(replacement);
    }

    final CatalogCompletion catalogCompletion(CatalogSource source, Boolean lowercase) {
        try {
            return CatalogCompletion.of(source, lowercase);
        } catch (IllegalArgumentException exception) {
            throw configuration().error(path, exception.getMessage());
        }
    }

    final CatalogCompletion valueCatalog() {
        return valueCatalog;
    }

    final void setCatalogSuggestions(CatalogCompletion completion) {
        if (constraint.type() != Constraint.Type.STRING) {
            throw configuration().error(path, "Catalog autocomplete requires a String key without oneOf");
        }
        configuration().setValueCompletion(this, true);
        suggestions = Collections.emptyList();
        valueCatalog = completion;
    }

    final List<Object> suggestions() {
        return suggestions;
    }

    final void setSuggestions(List<?> values) {
        Objects.requireNonNull(values, "Autocomplete values");
        if (values.size() > SchemaLimits.MAX_CHOICES) {
            throw configuration().error(path, "Maximum 128 autocomplete values");
        }
        List<Object> copied = new ArrayList<>(values.size());
        Set<Object> distinct = new HashSet<>();
        for (Object value : values) {
            if (value == null) {
                throw configuration().error(path, "Autocomplete value cannot be null");
            }
            if (value instanceof String) {
                try {
                    SchemaLimits.choice((String) value);
                } catch (IllegalArgumentException exception) {
                    throw configuration().error(path, exception.getMessage());
                }
            } else if (value instanceof Double && !Double.isFinite((Double) value)) {
                throw configuration().error(path, "Autocomplete number must be finite");
            }
            Object identity = value instanceof Double && (Double) value == 0.0 ? 0.0 : value;
            if (!distinct.add(identity)) {
                throw configuration().error(path, "Duplicate autocomplete value: " + value);
            }
            copied.add(value);
        }
        configuration().setValueCompletion(this, !copied.isEmpty());
        suggestions = Collections.unmodifiableList(copied);
        valueCatalog = null;
    }

    final void verifySuggestions() {
        if (valueCatalog != null && constraint.type() != Constraint.Type.STRING) {
            throw configuration().error(path, "Catalog autocomplete requires a String key without oneOf");
        }
        for (Object value : suggestions) {
            if (!constraint.accepts(value)) {
                throw configuration().error(path, "Autocomplete value contradicts the key constraint: " + value);
            }
        }
    }
}
