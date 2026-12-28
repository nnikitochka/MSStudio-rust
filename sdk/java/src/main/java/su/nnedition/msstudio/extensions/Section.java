package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** YAML mapping. Новые узлы сразу принадлежат этой секции и не перемещаются. */
public class Section extends Element<Section> {
    private final Map<String, Element<?>> children = new LinkedHashMap<>();
    private CatalogCompletion keyCatalog;

    Section(Section parent, String name, boolean declared) {
        super(parent, name, declared ? Constraint.simple(Constraint.Type.MAPPING) : null);
    }

    public final List<Element<?>> getChildren() {
        return Collections.unmodifiableList(new ArrayList<>(children.values()));
    }

    public final Section section(String name) {
        return attach(new Section(this, literalName(name), true));
    }

    /** Одна произвольная секция mapping, но не элемент YAML sequence. */
    public final Section eachSection() {
        return attach(new Section(this, "*", true));
    }

    public final BooleanKey booleanKey(String name) {
        return attach(new BooleanKey(this, literalName(name)));
    }

    public final IntKey intKey(String name) {
        return attach(new IntKey(this, literalName(name)));
    }

    public final LongKey longKey(String name) {
        return attach(new LongKey(this, literalName(name)));
    }

    public final FloatKey floatKey(String name) {
        return attach(new FloatKey(this, literalName(name)));
    }

    public final DoubleKey doubleKey(String name) {
        return attach(new DoubleKey(this, literalName(name)));
    }

    public final StringKey stringKey(String name) {
        return attach(new StringKey(this, literalName(name)));
    }

    public final <E extends Enum<E>> EnumKey<E> enumKey(String name, Class<E> type) {
        return attach(new EnumKey<>(this, literalName(name), type));
    }

    public final ListKey listKey(String name) {
        return attach(new ListKey(this, literalName(name)));
    }

    /** Подсказывает имена дочерних ключей mapping из выбранного справочника. */
    public final Section suggestKeys(CatalogSource source) {
        return assignKeyCatalog(catalogCompletion(source, null));
    }

    /** Начальный регистр, пока нет букв в префиксе; только для материалов. */
    public final Section suggestKeys(CatalogSource source, boolean lowercase) {
        return assignKeyCatalog(catalogCompletion(source, lowercase));
    }

    /** Совместимый способ указать справочник материалов. */
    public final Section materialKeys(boolean lowercase) {
        return suggestKeys(CatalogSource.BUKKIT_MATERIALS, lowercase);
    }

    public final Section clearKeySuggestions() {
        configuration().setKeyCompletion(this, false);
        keyCatalog = null;
        return this;
    }

    private Section assignKeyCatalog(CatalogCompletion completion) {
        configuration().setKeyCompletion(this, true);
        keyCatalog = completion;
        return this;
    }

    private String literalName(String name) {
        try {
            return SchemaLimits.literalKey(name);
        } catch (IllegalArgumentException exception) {
            List<String> invalidPath = new ArrayList<>(path());
            invalidPath.add(name);
            throw configuration().error(invalidPath, exception.getMessage());
        }
    }

    final CatalogCompletion keyCatalog() {
        return keyCatalog;
    }

    final <T extends Element<?>> T attach(T child) {
        if (child.getParent() != this || children.containsKey(child.getName())) {
            throw configuration().error(child.path(), "Duplicate key or incompatible parent");
        }
        if (child.constraint() != null) {
            configuration().declareRule(child);
        }
        children.put(child.getName(), child);
        return child;
    }

    // Адаптер v0.1 может описывать только конечный путь, без проверки предков.
    final Section legacySection(String name) {
        Element<?> existing = children.get(name);
        if (existing == null) {
            return attach(new Section(this, name, false));
        }
        if (!(existing instanceof Section)) {
            throw configuration().error(existing.path(), "Scalar key cannot contain a section");
        }
        return (Section) existing;
    }

    final void legacyRule(String name, Constraint constraint) {
        Element<?> existing = children.get(name);
        if (constraint.type() == Constraint.Type.MAPPING) {
            Section section = legacySection(name);
            if (section.constraint() != null) {
                throw configuration().error(section.path(), "Duplicate mapping declaration");
            }
            section.replaceConstraint(constraint);
        } else if (existing == null) {
            attach(new LegacyElement(this, name, constraint));
        } else {
            throw configuration().error(existing.path(), "Duplicate or incompatible key declaration");
        }
    }
    @Override
    Section self() {
        return this;
    }

}
