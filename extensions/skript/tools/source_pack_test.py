"""Синтетические проверки, без скачивания и исполнения Java."""

import importlib.util
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("source_pack", Path(__file__).with_name("source-pack.py"))
PACK = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PACK)

LEGACY = r'''
package illustrative;
import ch.njol.skript.Skript;
@Name("Synthetic effect")
@Description({"Synthetic example", "Proven documentation"})
@Since("6.2")
@Example(value = "sample effect")
class Example {
    static {
        Skript.registerEffect(Example.class, "demo [a] %text%" + " quietly",
            "choose [:tag] mode %*string%");
        Other.registerEffect(Example.class, "not a Skript registration");
        Skript.registerEffect(Example.class, dynamic());
        Skript.registerEvent("*Synthetic event", Example.class, Other.class,
                "demonstrate <.*>")
            .description("A synthetic event.").since("6.9");
    }
}
'''
MODERN = '''
package example;
import org.skriptlang.skript.registration.SyntaxInfo;
import org.skriptlang.skript.registration.SyntaxRegistry;
class Modern {
    void register(SyntaxRegistry registry) {
        registry.register(SyntaxRegistry.CONDITION, SyntaxInfo.builder(Modern.class)
            .addPatterns("%objects% contain[1:s] %objects%", "nothing [:unused]")
            .supplier(Modern::new).build());
    }
}
'''


class Sources(unittest.TestCase):
    def test_exact_legacy_calls_preserve_marks_and_official_annotations(self):
        emitted = list(PACK.entries(Path("Example.java"), LEGACY.encode()))
        self.assertEqual(len(emitted), 2)
        kind, entry = emitted[0]
        self.assertEqual(kind, "effects")
        self.assertEqual(entry["patterns"], ["demo [a] %text% quietly", "choose [:tag] mode %*string%"])
        self.assertEqual(entry["name"], "Synthetic effect")
        self.assertEqual(entry["since"], ["6.2"])
        self.assertEqual(entry["examples"], ["sample effect"])
        self.assertEqual(emitted[1][1]["name"], "Synthetic event")
        self.assertEqual(emitted[1][1]["description"], "A synthetic event.")

    def test_metadata_does_not_follow_foreign_registered_class(self):
        source = """
          import ch.njol.skript.Skript;
          @Name("Owner class documentation")
          class Owner {
            static { Skript.registerEffect(Other.class, "demo use %text%"); }
          }
        """
        _, entry = next(PACK.entries(Path("Owner.java"), source.encode()))
        self.assertEqual(entry["source_class"], "Other")
        self.assertEqual(entry["name"], "Other")

    def test_modern_key_and_free_text_are_not_combined(self):
        emitted = list(PACK.entries(Path("Modern.java"), MODERN.encode()))
        self.assertEqual(len(emitted), 1)
        self.assertEqual(emitted[0][0], "conditions")
        self.assertIn("%objects% contain[1:s] %objects%", emitted[0][1]["patterns"])
        broken = MODERN.replace(".build()", "")
        self.assertEqual(list(PACK.entries(Path("Modern.java"), broken.encode())), [])

    def test_modern_singular_pattern_and_optional_effect_section(self):
        changed = MODERN.replace(
            '.addPatterns("%objects% contain[1:s] %objects%", "nothing [:unused]")',
            '.addPattern("%objects% contain[1:s] %objects%")',
        )
        self.assertEqual(len(list(PACK.entries(Path("Modern.java"), changed.encode()))), 1)
        effect_section = """
          import ch.njol.skript.Skript;
          class Synthetic extends EffectSection {
            static { Skript.registerSection(Synthetic.class, "demo wait %timespan%"); }
            boolean init() { if (hasSection()) { return load(); } return true; }
          }
        """
        kinds = [kind for kind, _ in PACK.entries(Path("Synthetic.java"), effect_section.encode())]
        self.assertEqual(kinds, ["sections", "effects"])
        required = effect_section.replace("return true", "return false")
        kinds = [kind for kind, _ in PACK.entries(Path("Synthetic.java"), required.encode())]
        self.assertEqual(kinds, ["sections"])

    def test_paired_patterns_and_conditional_literal_properties(self):
        source = """
          import ch.njol.skript.Skript;
          import ch.njol.skript.util.Patterns;
          class Example {
            static final Patterns<Mode> TABLE = new Patterns<>(new Object[][] {
              {"demo first %text%", Mode.FIRST}, {"demo second %number%", Mode.SECOND}
            });
            static { Skript.registerEffect(Example.class, TABLE.getPatterns()); }
          }
        """
        entries = list(PACK.entries(Path("Example.java"), source.encode(), table_api=True))
        self.assertEqual(entries[0][1]["patterns"], ["demo first %text%", "demo second %number%"])
        self.assertFalse(list(PACK.entries(Path("Example.java"), source.encode(), table_api=False)))
        tokens = PACK.tokens('"players" + (condition ? "/entities" : "")')
        self.assertEqual(PACK.property_values(tokens), ["players/entities", "players"])

    def test_skbee_fluent_registration_requires_terminal_call(self):
        source = """
          import com.github.shanebeee.skr.Registration;
          class Synthetic {
            static void register(Registration reg) {
              reg.newEffect(Synthetic.class, "demo use %text%")
                  .name("Synthetic effect").since("3.26.0").register();
              reg.newEffect(Synthetic.class, "discarded builder").name("not registered");
            }
          }
        """
        emitted = list(PACK.entries(Path("Synthetic.java"), source.encode()))
        self.assertEqual(len(emitted), 1)
        self.assertEqual(emitted[0][0], "effects")
        self.assertEqual(emitted[0][1]["patterns"], ["demo use %text%"])
        self.assertEqual(emitted[0][1]["name"], "Synthetic effect")

    def test_quoted_hash_capability_comes_from_code_not_comments_or_version(self):
        modern = """
          class Node {
            void splitLine(String line, AtomicBoolean inBlockComment) {
              if (trimmed.equals("###")) {
                inBlockComment.set(!inBlockComment.get());
              }
              state = SplitLineState.update(c, state, previousState);
              switch (c) {
                case '#': if (state == STRING) return STRING; return HALT;
              }
            }
          }
        """
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            node = path / "ch/njol/skript/config/Node.java"
            node.parent.mkdir(parents=True)
            node.write_text(modern, encoding="utf-8")
            self.assertEqual(PACK.detect_line_dialect(path), "quoted_hash")
            node.write_text("/* " + modern + " */", encoding="utf-8")
            self.assertIsNone(PACK.detect_line_dialect(path))

    def test_source_pack_tags_and_hashes_survive_extraction(self):
        class Args:
            name = "Synthetic"
            version = "6.2"
            tag = "example tag"
            license = "MIT"
            artifact_sha256 = None

        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            (path / "Example.java").write_text(LEGACY, encoding="utf-8")
            first, count, _ = PACK.build(path, Args)
            second, _, _ = PACK.build(path, Args)
        self.assertEqual(first, second)
        self.assertEqual(count, 1)
        self.assertEqual(first["source"]["version"], "6.2")
        self.assertEqual(len(first["source"]["source_tree_sha256"]), 64)


if __name__ == "__main__":
    unittest.main()
