package su.nnedition.msstudio.extensions;

import java.util.ArrayList;
import java.util.List;

public final class BooleanKey extends Element<BooleanKey> {
    BooleanKey(Section parent, String name) {
        super(parent, name, Constraint.simple(Constraint.Type.BOOLEAN));
    }

    public BooleanKey autocomplete(boolean... values) {
        List<Boolean> copied = new ArrayList<>(values.length);
        for (boolean value : values) {
            copied.add(value);
        }
        setSuggestions(copied);
        return this;
    }
    @Override
    BooleanKey self() {
        return this;
    }

}
