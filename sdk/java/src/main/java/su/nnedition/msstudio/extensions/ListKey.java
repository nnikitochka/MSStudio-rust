package su.nnedition.msstudio.extensions;

/** Проверка структуры YAML sequence, пока без ограничений её элементов. */
public final class ListKey extends Element<ListKey> {
    ListKey(Section parent, String name) {
        super(parent, name, Constraint.simple(Constraint.Type.SEQUENCE));
    }
    @Override
    ListKey self() {
        return this;
    }

}
