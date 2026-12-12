import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;

/** Generates the Java 25 identifier property table; not used by the Rust build. */
class JavaIdentifiers {
    public static void main(String[] args) throws Exception {
        if (Runtime.version().feature() != 25) {
            throw new IllegalStateException("JDK 25 is required");
        }
        if (args.length != 2 || !(args[0].equals("--write") || args[0].equals("--check"))) {
            throw new IllegalArgumentException("usage: JavaIdentifiers --write|--check OUTPUT");
        }
        StringBuilder out = new StringBuilder();
        out.append("// Generated with JDK 25 Character.isJavaIdentifierStart/Part.\n");
        out.append("// Regenerate: $JAVA25_HOME/bin/java crates/jux_lexer/tools/JavaIdentifiers.java --write crates/jux_lexer/src/java_identifiers.rs\n\n");
        out.append("const RANGES: &[(u32, u32, u8)] = &[\n");
        int start = -1, previous = -1, flags = 0;
        for (int cp = 0; cp <= 0x10ffff; cp++) {
            int next = cp >= 0xd800 && cp <= 0xdfff ? 0
                : (Character.isJavaIdentifierStart(cp) ? 1 : 0)
                    | (Character.isJavaIdentifierPart(cp) ? 2 : 0);
            if (next != flags || (next != 0 && cp != previous + 1)) {
                if (flags != 0) {
                    out.append(String.format(Locale.ROOT, "    (0x%X, 0x%X, %d),\n", start, previous, flags));
                }
                start = cp;
                flags = next;
            }
            previous = cp;
        }
        if (flags != 0) {
            out.append(String.format(Locale.ROOT, "    (0x%X, 0x%X, %d),\n", start, previous, flags));
        }
        out.append("];\n");
        out.append("\n#[inline]\npub(crate) fn has_property(ch: char, mask: u8) -> bool {\n");
        out.append("    let cp = ch as u32;\n");
        out.append("    RANGES\n        .binary_search_by(|&(start, end, _)| {\n");
        out.append("            if cp < start {\n                std::cmp::Ordering::Greater\n");
        out.append("            } else if cp > end {\n                std::cmp::Ordering::Less\n");
        out.append("            } else {\n                std::cmp::Ordering::Equal\n            }\n        })\n");
        out.append("        .is_ok_and(|index| RANGES[index].2 & mask != 0)\n}\n");
        Path path = Path.of(args[1]);
        String generated = out.toString();
        if (args[0].equals("--write")) {
            Files.writeString(path, generated, StandardCharsets.UTF_8);
        } else if (!Files.readString(path, StandardCharsets.UTF_8).equals(generated)) {
            System.err.println("generated identifier table differs: " + path);
            System.exit(1);
        }
    }
}
