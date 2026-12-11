package oracle;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import org.yaml.snakeyaml.LoaderOptions;
import org.yaml.snakeyaml.Yaml;
import org.yaml.snakeyaml.constructor.SafeConstructor;

/** Static facts about the delivered repository (files under /cleanroom-src); nothing here runs the project. */
final class Project {
    private Project() {}

    static Path root() {
        return Env.src();
    }

    /** All files below src/test with the given suffix. */
    static List<Path> testFiles(String suffix) {
        List<Path> out = new ArrayList<>();
        for (Path p : Env.files(root().resolve("src/test"))) {
            if (p.getFileName().toString().endsWith(suffix)) {
                out.add(p);
            }
        }
        return out;
    }

    static String baseName(Path p) {
        String n = p.getFileName().toString();
        return n.substring(0, n.lastIndexOf('.'));
    }

    // ---- compose.yaml -------------------------------------------------------------------------------------------

    private static Map<String, Object> composeDoc;

    /** The parsed root compose.yaml; an AssertionError when it is missing or not a YAML mapping. */
    @SuppressWarnings("unchecked")
    static synchronized Map<String, Object> compose() {
        if (composeDoc == null) {
            Path p = root().resolve("compose.yaml");
            if (!Files.isRegularFile(p)) {
                throw new AssertionError("there is no compose.yaml at the repository root (" + p + ")");
            }
            Object o;
            try {
                o = new Yaml(new SafeConstructor(new LoaderOptions())).load(Env.read(p));
            } catch (RuntimeException e) {
                throw new AssertionError("compose.yaml is not valid YAML: " + e.getMessage(), e);
            }
            if (!(o instanceof Map)) {
                throw new AssertionError("compose.yaml is not a YAML mapping");
            }
            composeDoc = (Map<String, Object>) o;
        }
        return composeDoc;
    }

    @SuppressWarnings("unchecked")
    static Map<String, Object> composeServices() {
        Object s = compose().get("services");
        if (!(s instanceof Map)) {
            throw new AssertionError("compose.yaml has no `services` mapping");
        }
        return (Map<String, Object>) s;
    }

    @SuppressWarnings("unchecked")
    static Map<String, Object> dbService() {
        Object db = composeServices().get("db");
        if (!(db instanceof Map)) {
            throw new AssertionError("compose.yaml has no service `db` (services: " + composeServices().keySet() + ")");
        }
        return (Map<String, Object>) db;
    }

    /** The service environment as a map (compose allows a mapping or a list of KEY=VALUE strings). */
    @SuppressWarnings("unchecked")
    static Map<String, String> dbEnvironment() {
        Object env = dbService().get("environment");
        Map<String, String> out = new LinkedHashMap<>();
        if (env instanceof Map) {
            for (Map.Entry<Object, Object> e : ((Map<Object, Object>) env).entrySet()) {
                out.put(String.valueOf(e.getKey()), e.getValue() == null ? "" : String.valueOf(e.getValue()));
            }
        } else if (env instanceof List) {
            for (Object o : (List<Object>) env) {
                String s = String.valueOf(o);
                int i = s.indexOf('=');
                out.put(i < 0 ? s : s.substring(0, i), i < 0 ? "" : s.substring(i + 1));
            }
        }
        return out;
    }

    /** The healthcheck test as one string. */
    @SuppressWarnings("unchecked")
    static String dbHealthcheck() {
        Object hc = dbService().get("healthcheck");
        if (!(hc instanceof Map)) {
            return null;
        }
        Object t = ((Map<String, Object>) hc).get("test");
        if (t instanceof List) {
            StringBuilder sb = new StringBuilder();
            for (Object o : (List<Object>) t) {
                sb.append(o).append(' ');
            }
            return sb.toString().trim();
        }
        return t == null ? null : String.valueOf(t);
    }

    /** True when any key or scalar value anywhere in the YAML tree contains the word (ignoring case). */
    @SuppressWarnings("unchecked")
    static boolean yamlMentions(Object node, String word) {
        String w = word.toLowerCase(Locale.ROOT);
        if (node instanceof Map) {
            for (Map.Entry<Object, Object> e : ((Map<Object, Object>) node).entrySet()) {
                if (String.valueOf(e.getKey()).toLowerCase(Locale.ROOT).contains(w) || yamlMentions(e.getValue(), word)) {
                    return true;
                }
            }
            return false;
        }
        if (node instanceof List) {
            for (Object o : (List<Object>) node) {
                if (yamlMentions(o, word)) {
                    return true;
                }
            }
            return false;
        }
        return node != null && String.valueOf(node).toLowerCase(Locale.ROOT).contains(w);
    }
}
