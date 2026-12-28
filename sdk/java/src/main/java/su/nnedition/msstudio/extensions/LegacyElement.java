package su.nnedition.msstudio.extensions;

/** Внутренний узел адаптера; участвует в том же дереве и сериализации. */
final class LegacyElement extends Element<LegacyElement> {
    LegacyElement(Section parent, String name, Constraint constraint) {
        super(parent, name, constraint);
    }
    @Override
    LegacyElement self() {
        return this;
    }

}
