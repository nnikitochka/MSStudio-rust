package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.List;

/** Числовой YAML-ключ с типизированным диапазоном и подсказками. */
public final class LongKey extends Element<LongKey> {
    LongKey(Section parent, String name) {
        super(parent, name, Constraint.integer(Long.MIN_VALUE, Long.MAX_VALUE));
    }

    public LongKey range(long min, long max) {
        configureConstraint(() -> Constraint.integer(min, max));
        return this;
    }

    public long getMin() {
        return constraint().min().longValue();
    }

    public long getMax() {
        return constraint().max().longValue();
    }

    public LongKey autocomplete(long... values) {
        List<Object> copied = new ArrayList<>(values.length);
        for (long value : values) {
            copied.add(value);
        }
        setSuggestions(copied);
        return this;
    }
    @Override
    LongKey self() {
        return this;
    }

}
