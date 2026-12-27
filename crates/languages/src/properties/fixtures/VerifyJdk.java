import java.io.StringReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import java.util.Properties;

// Независимая проверка сохранённых тестовых результатов на JVM (не часть MSStudio).
class VerifyJdk {
    public static void main(String[] args) throws Exception {
        int checked = 0;
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            String[] columns = line.split("\t", -1);
            String input = new String(HexFormat.of().parseHex(columns[2]), StandardCharsets.UTF_8);
            String actual = "ok";
            try {
                new Properties().load(new StringReader(input));
            } catch (IllegalArgumentException ex) {
                actual = "invalid";
            }
            if (!actual.equals(columns[1])) {
                throw new AssertionError(columns[0] + ": expected " + columns[1] + ", got " + actual);
            }
            checked++;
        }
        System.out.println("Verified cases: " + checked);
    }
}
