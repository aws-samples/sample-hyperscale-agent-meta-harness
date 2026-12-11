package oracle;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;
import java.util.stream.Stream;

/** Paths and environment of the oracle tier (set by run.sh; the defaults match the clean room). */
final class Env {
    private Env() {}

    static String get(String key, String def) {
        String v = System.getenv(key);
        return v == null || v.isEmpty() ? def : v;
    }

    /** The delivered project's source tree (the tier's working directory). */
    static Path src() {
        return Paths.get(get("ORACLE_SRC", "/cleanroom-src"));
    }

    static Path logDir() {
        return Paths.get(get("ORACLE_LOG_DIR", "/cleanroom-oracle-out/logs"));
    }

    /** The compose `db` as the tier sees it (the cleanroom.json env gives the same value). */
    static String datasourceUrl() {
        return get("SPRING_DATASOURCE_URL", "jdbc:postgresql://db:5432/app");
    }

    /** The last lines of a text file (empty text when it cannot be read). */
    static String tail(Path file, int lines) {
        if (file == null) {
            return "";
        }
        try {
            List<String> all = Files.readAllLines(file, StandardCharsets.UTF_8);
            int from = Math.max(0, all.size() - lines);
            return String.join("\n", all.subList(from, all.size()));
        } catch (IOException | RuntimeException e) {
            return "(cannot read " + file + ": " + e + ")";
        }
    }

    /** Regular files below root (without target/ and .git/), sorted. */
    static List<Path> files(Path root) {
        List<Path> out = new ArrayList<>();
        if (!Files.isDirectory(root)) {
            return out;
        }
        try (Stream<Path> s = Files.walk(root)) {
            s.filter(Files::isRegularFile)
                    .filter(p -> {
                        for (Path part : root.relativize(p)) {
                            String n = part.toString();
                            if (n.equals("target") || n.equals(".git") || n.equals("node_modules") || n.equals("test-results")) {
                                return false;
                            }
                        }
                        return true;
                    })
                    .sorted()
                    .forEach(out::add);
        } catch (IOException e) {
            throw new AssertionError("cannot walk " + root + ": " + e, e);
        }
        return out;
    }

    static String read(Path p) {
        try {
            return Files.readString(p, StandardCharsets.UTF_8);
        } catch (IOException e) {
            throw new AssertionError("cannot read " + p + ": " + e, e);
        }
    }
}
