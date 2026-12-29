package su.nnedition.msstudio.extensions;

import java.util.Collections;
import java.util.List;

/** Неизменяемое ограничение, общее для типизированного API и старого адаптера. */
final class Constraint {
    enum Type {
        INTEGER("integer"), NUMBER("number"), BOOLEAN("boolean"), STRING("string"),
        ONE_OF("one_of"), MAPPING("mapping"), SEQUENCE("sequence");

        private final String wireName;

        Type(String wireName) {
            this.wireName = wireName;
        }

        String wireName() {
            return wireName;
        }
    }

    private final Type type;
    private final Number min;
    private final Number max;
    private final List<String> values;
    private final boolean ignoreCase;

    private Constraint(Type type, Number min, Number max, List<String> values, boolean ignoreCase) {
        this.type = type;
        this.min = min;
        this.max = max;
        this.values = values;
        this.ignoreCase = ignoreCase;
    }

    static Constraint simple(Type type) {
        return new Constraint(type, null, null, Collections.emptyList(), false);
    }

    static Constraint integer(long min, long max) {
        if (min > max) {
            throw new IllegalArgumentException("Minimum integer exceeds maximum");
        }
        return new Constraint(Type.INTEGER, min, max, Collections.emptyList(), false);
    }

    static Constraint number(double min, double max) {
        if (!Double.isFinite(min) || !Double.isFinite(max) || min > max) {
            throw new IllegalArgumentException("Numeric bounds must be finite and ordered");
        }
        return new Constraint(Type.NUMBER, min, max, Collections.emptyList(), false);
    }

    static Constraint oneOf(List<String> values, boolean ignoreCase) {
        return new Constraint(Type.ONE_OF, null, null, SchemaLimits.choices(values), ignoreCase);
    }

    Type type() {
        return type;
    }

    Number min() {
        return min;
    }

    Number max() {
        return max;
    }

    List<String> values() {
        return values;
    }

    boolean ignoreCase() {
        return ignoreCase;
    }

    boolean accepts(Object value) {
        switch (type) {
            case INTEGER:
                if (!(value instanceof Long) && !(value instanceof Integer)) {
                    return false;
                }
                long integer = ((Number) value).longValue();
                return integer >= min.longValue() && integer <= max.longValue();
            case NUMBER:
                if (!(value instanceof Number)) {
                    return false;
                }
                double number = ((Number) value).doubleValue();
                return Double.isFinite(number) && number >= min.doubleValue() && number <= max.doubleValue();
            case BOOLEAN:
                return value instanceof Boolean;
            case STRING:
                return value instanceof String;
            case ONE_OF:
                if (!(value instanceof String)) {
                    return false;
                }
                for (String choice : values) {
                    if (choice.equals(value) || ignoreCase && equalsAsciiIgnoreCase(choice, (String) value)) {
                        return true;
                    }
                }
                return false;
            default:
                return false;
        }
    }

    private static boolean equalsAsciiIgnoreCase(String left, String right) {
        if (left.length() != right.length()) {
            return false;
        }
        for (int i = 0; i < left.length(); i++) {
            if (asciiLower(left.charAt(i)) != asciiLower(right.charAt(i))) {
                return false;
            }
        }
        return true;
    }

    private static char asciiLower(char value) {
        return value >= 'A' && value <= 'Z' ? (char) (value + 'a' - 'A') : value;
    }
}
