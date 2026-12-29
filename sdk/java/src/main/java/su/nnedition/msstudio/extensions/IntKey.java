package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.List;

/** Числовой YAML-ключ с типизированным диапазоном и подсказками. */
public final class IntKey extends Element<IntKey> {
    IntKey(Section parent, String name) {
        super(parent, name, Constraint.integer(Integer.MIN_VALUE, Integer.MAX_VALUE));
    }

    public IntKey range(int min, int max) {
        configureConstraint(() -> Constraint.integer(min, max));
        return this;
    }

    public int getMin() {
        return constraint().min().intValue();
    }

    public int getMax() {
        return constraint().max().intValue();
    }

    public IntKey autocomplete(int... values) {
        List<Object> copied = new ArrayList<>(values.length);
        for (int value : values) {
            copied.add(value);
        }
        setSuggestions(copied);
        return this;
    }
    @Override
    IntKey self() {
        return this;
    }

}
