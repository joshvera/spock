import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

// Compile alongside sTLA+'s own Compare.java. Call only its case selectors.
public final class Selection {
    private static String tokens(List<String> values) {
        if (values.stream().anyMatch(s -> s.isEmpty() || s.matches(".*\\s.*"))) {
            throw new IllegalArgumentException("argument is ambiguous in TSV: " + values);
        }
        return String.join(" ", values);
    }

    public static void main(String[] args) throws Exception {
        var cases = new ArrayList<Compare.Case>();
        Compare.modules("tlc", Path.of(args[0]), cases);
        Compare.examples(Path.of(args[1]), cases);
        for (var row : cases) {
            System.out.println(String.join("\t", row.name, row.root.toString(), row.dir.toString(),
                    row.main, tokens(row.options), tokens(row.args)));
        }
    }
}
