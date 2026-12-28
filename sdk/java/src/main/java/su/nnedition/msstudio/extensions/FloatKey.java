package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.List;

/** Числовой YAML-ключ с типизированным диапазоном и подсказками. */
public final class FloatKey extends Element<FloatKey> {
    FloatKey(Section parent, String name) {
        super(parent, name, Constraint.number(decimal(-Float.MAX_VALUE), decimal(Float.MAX_VALUE)));
    }

    public FloatKey range(float min, float max) {
        configureConstraint(() -> Constraint.number(decimal(min), decimal(max)));
        return this;
    }

    public float getMin() {
        return constraint().min().floatValue();
    }

    public float getMax() {
        return constraint().max().floatValue();
    }

    public FloatKey autocomplete(float... values) {
        List<Object> copied = new ArrayList<>(values.length);
        for (float value : values) {
            copied.add(decimal(value));
        }
        setSuggestions(copied);
        return this;
    }

    // YAML и JSON используют десятичное представление, а не битовый float32.
    private static double decimal(float value) {
        return Double.parseDouble(Float.toString(value));
    }
    @Override
    FloatKey self() {
        return this;
    }

}
