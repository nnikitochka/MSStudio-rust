package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.List;

/** Числовой YAML-ключ с типизированным диапазоном и подсказками. */
public final class DoubleKey extends Element<DoubleKey> {
    DoubleKey(Section parent, String name) {
        super(parent, name, Constraint.number(-Double.MAX_VALUE, Double.MAX_VALUE));
    }

    public DoubleKey range(double min, double max) {
        configureConstraint(() -> Constraint.number(min, max));
        return this;
    }

    public double getMin() {
        return constraint().min().doubleValue();
    }

    public double getMax() {
        return constraint().max().doubleValue();
    }

    public DoubleKey autocomplete(double... values) {
        List<Object> copied = new ArrayList<>(values.length);
        for (double value : values) {
            copied.add(value);
        }
        setSuggestions(copied);
        return this;
    }
    @Override
    DoubleKey self() {
        return this;
    }

}
