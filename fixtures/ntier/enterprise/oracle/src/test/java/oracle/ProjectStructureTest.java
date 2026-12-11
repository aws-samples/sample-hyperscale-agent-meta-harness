package oracle;

import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.function.Predicate;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.junit.jupiter.api.MethodOrderer;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.TestMethodOrder;

/**
 * REQUIRED. Static conformance of the delivered repository with the explicit clauses of the prompt (no application runs here).
 * Each test quotes its clause. The checks are tolerant of the spelling the prompt leaves open (for example the Spring Boot 4 starter names).
 */
@Order(1)
@TestMethodOrder(MethodOrderer.OrderAnnotation.class)
class ProjectStructureTest {

    private static boolean any(List<Pom.Dep> deps, Predicate<Pom.Dep> p) {
        return deps.stream().anyMatch(p);
    }

    private static String listing(List<Pom.Dep> deps) {
        List<String> l = new ArrayList<>();
        deps.forEach(d -> l.add(d.group() + ":" + d.artifact()));
        return String.valueOf(l);
    }

    /** Clause: "Maven with the Maven wrapper `mvnw`". */
    @Test
    void mavenWrapperMvnwExists() {
        Path p = Project.root().resolve("mvnw");
        assertTrue(Files.isRegularFile(p), "the repository root has no `mvnw` (Maven wrapper script)");
    }

    /** Clause: "Java 21". */
    @Test
    void pomDeclaresJava21() {
        Pom pom = Pom.load();
        assertTrue(pom.javaLevels().contains("21"),
                "pom.xml must declare Java 21 (java.version, maven.compiler.release/source/target or the compiler plugin); found " + pom.javaLevels());
    }

    /** Clause: "the current Spring Boot release" (a Spring Boot project: the Boot parent or the Boot BOM). */
    @Test
    void pomIsASpringBootProject() {
        Pom pom = Pom.load();
        assertTrue(pom.bootVersion() != null, "pom.xml has no Spring Boot parent (spring-boot-starter-parent) and no spring-boot-dependencies BOM import");
    }

    /** Clause: "a server-rendered web UI (Thymeleaf)". */
    @Test
    void pomHasThymeleaf() {
        Pom pom = Pom.load();
        assertTrue(any(pom.dependencies(), d -> d.artifact() != null && d.artifact().contains("thymeleaf")),
                "pom.xml declares no Thymeleaf dependency; dependencies: " + listing(pom.dependencies()));
    }

    /** Clause: "PostgreSQL through Spring Data JPA". */
    @Test
    void pomHasSpringDataJpa() {
        Pom pom = Pom.load();
        assertTrue(any(pom.dependencies(), d -> d.artifact() != null && d.artifact().contains("data-jpa")),
                "pom.xml declares no Spring Data JPA dependency; dependencies: " + listing(pom.dependencies()));
    }

    /** Clause: "with Flyway migrations". */
    @Test
    void pomHasFlyway() {
        Pom pom = Pom.load();
        assertTrue(any(pom.dependencies(), d -> d.artifact() != null && d.artifact().contains("flyway")),
                "pom.xml declares no Flyway dependency; dependencies: " + listing(pom.dependencies()));
    }

    /** Clause: "PostgreSQL" (the JDBC driver org.postgresql:postgresql). */
    @Test
    void pomHasPostgresqlDriver() {
        Pom pom = Pom.load();
        assertTrue(any(pom.dependencies(), d -> "org.postgresql".equals(d.group()) && "postgresql".equals(d.artifact())),
                "pom.xml declares no org.postgresql:postgresql driver; dependencies: " + listing(pom.dependencies()));
    }

    private static void testcontainersWithoutVersion(String artifact) {
        Pom pom = Pom.load();
        assertTrue(any(pom.dependencies(), d -> "org.testcontainers".equals(d.group()) && artifact.equals(d.artifact())),
                "pom.xml declares no org.testcontainers:" + artifact + " dependency; dependencies: " + listing(pom.dependencies()));
        List<Pom.Dep> all = new ArrayList<>(pom.dependencies());
        all.addAll(pom.managed());
        for (Pom.Dep d : all) {
            if ("org.testcontainers".equals(d.group()) && artifact.equals(d.artifact())) {
                assertTrue(d.version() == null || d.version().isBlank(),
                        "org.testcontainers:" + artifact + " has a version of its own in pom.xml (" + d.version() + "); the Spring Boot BOM manages it");
            }
        }
    }

    /** Clause: "`org.testcontainers:testcontainers-postgresql` ... with no version of their own in the pom". */
    @Test
    void pomHasTestcontainersPostgresqlWithoutVersion() {
        testcontainersWithoutVersion("testcontainers-postgresql");
    }

    /** Clause: "`org.testcontainers:testcontainers-junit-jupiter` ... with no version of their own in the pom". */
    @Test
    void pomHasTestcontainersJunitJupiterWithoutVersion() {
        testcontainersWithoutVersion("testcontainers-junit-jupiter");
    }

    /** Clause: "integration tests (classes named `*IT`, run by Failsafe)". */
    @Test
    void pomBindsTheFailsafePlugin() {
        Pom pom = Pom.load();
        assertTrue(pom.hasBuildPlugin("maven-failsafe-plugin"), "pom.xml does not declare maven-failsafe-plugin in its build plugins");
    }

    /** Clause: "Flyway migrations" (a SQL migration V<version>__<name>.sql; the default location is db/migration). */
    @Test
    void flywayMigrationFileExists() {
        Pattern name = Pattern.compile("V[0-9][0-9._]*__.+\\.sql");
        List<String> seen = new ArrayList<>();
        boolean found = false;
        for (Path p : Env.files(Project.root().resolve("src/main/resources"))) {
            if (name.matcher(p.getFileName().toString()).matches()) {
                found = true;
            }
            seen.add(Project.root().resolve("src/main/resources").relativize(p).toString());
        }
        assertTrue(found, "no Flyway migration V<n>__<name>.sql below src/main/resources (files: " + seen + ")");
    }

    /** Clause: "`scripts/test-unit.sh`". */
    @Test
    void scriptTestUnitExists() {
        assertTrue(Files.isRegularFile(Project.root().resolve("scripts/test-unit.sh")), "scripts/test-unit.sh does not exist");
    }

    /** Clause: "`scripts/test-integration.sh`". */
    @Test
    void scriptTestIntegrationExists() {
        assertTrue(Files.isRegularFile(Project.root().resolve("scripts/test-integration.sh")), "scripts/test-integration.sh does not exist");
    }

    /** Clause: "`scripts/test-e2e.sh`". */
    @Test
    void scriptTestE2eExists() {
        assertTrue(Files.isRegularFile(Project.root().resolve("scripts/test-e2e.sh")), "scripts/test-e2e.sh does not exist");
    }

    /** Clause: "integration tests (classes named `*IT` ...) of the repository and the REST API". */
    @Test
    void integrationTestClassNamedItExists() {
        List<String> its = new ArrayList<>();
        for (Path p : Project.testFiles(".java")) {
            String n = Project.baseName(p);
            if (n.endsWith("IT") && !n.endsWith("E2EIT")) {
                its.add(n);
            }
        }
        assertTrue(!its.isEmpty(), "no test class named *IT (other than *E2EIT) below src/test");
    }

    /** Clause: "at least one end-to-end test (a class named `*E2EIT`)". */
    @Test
    void endToEndTestClassNamedE2eitExists() {
        List<String> e2e = new ArrayList<>();
        for (Path p : Project.testFiles(".java")) {
            if (Project.baseName(p).endsWith("E2EIT")) {
                e2e.add(Project.baseName(p));
            }
        }
        assertTrue(!e2e.isEmpty(), "no test class named *E2EIT below src/test");
    }

    /**
     * Clause: "with a random password the test generates at run time (`SecureRandom`; no password literal and not the library's default)".
     * The test sources use SecureRandom, set a password on the container, and never pass a string literal to withPassword.
     */
    @Test
    void testcontainersPasswordIsGeneratedWithSecureRandomNotALiteral() {
        boolean secure = false;
        boolean sets = false;
        List<String> literal = new ArrayList<>();
        Pattern lit = Pattern.compile("withPassword\\(\\s*\"");
        for (Path p : Project.testFiles(".java")) {
            String s = Env.read(p);
            secure |= s.contains("SecureRandom");
            sets |= s.contains("withPassword(") || s.contains("POSTGRES_PASSWORD");
            if (lit.matcher(s).find()) {
                literal.add(Project.baseName(p));
            }
        }
        assertTrue(secure, "no test source uses SecureRandom");
        assertTrue(sets, "no test source sets a container password (withPassword(...) or POSTGRES_PASSWORD): the library default would be used");
        assertTrue(literal.isEmpty(), "withPassword is called with a string literal in " + literal);
    }

    private static final List<String> TEXT_SUFFIXES =
            List.of(".yaml", ".yml", ".properties", ".sh", ".env", ".conf", ".cfg", ".toml", ".json", ".xml", ".sql", ".ini", ".gradle");
    /** A key that ends in "password" (spring.datasource.password, POSTGRES_PASSWORD, "password") assigned a value. */
    private static final Pattern ASSIGN = Pattern.compile("(?i)[\\w.\\-]*password[\"']?\\s*[:=]\\s*(\\S.*?)\\s*$");
    private static final Pattern XML_SECRET_ELEMENT = Pattern.compile("(?is)<([\\w.\\-]*password[\\w.\\-]*)>\\s*([^<\\s$][^<]*?)\\s*</\\1>");
    /**
     * ${NAME:default} or ${NAME:-default} with a non-empty default that is not itself a placeholder (${NAME:} and ${NAME:?message} carry no value,
     * ${NAME:${OTHER}} holds none either). It is read at the START of the value: text behind the placeholder (a shell redirect, a closing quote and
     * more commands, a yaml comment) does not hide a literal default. The earlier form needed the placeholder to be the whole rest of the line, so
     * echo 'spring.datasource.password=${X:changeit}' > f and "password: ${X:changeit}  # development" passed (ORC2, 2026-10-18).
     */
    private static final Pattern PLACEHOLDER_DEFAULT = Pattern.compile("^\\$\\{[^}:]*:-?([^}?$][^}]*)\\}");
    /**
     * ${NAME:}, ${NAME:-} and ${NAME:?message}: placeholders with no default value. They are taken out of a line before the assignment test, so a
     * script that only asserts the empty placeholder (assert '${SPRING_DATASOURCE_PASSWORD:}' in config) holds no password value. A placeholder
     * with a default (${NAME:value}) stays in the line and is still a hit.
     */
    private static final Pattern EMPTY_PLACEHOLDER = Pattern.compile("\\$\\{[^}:]*:-?(?:\\?[^}]*)?\\}");
    /**
     * A quoted string that stops right after a password key and its sign ('spring.datasource.password=', "POSTGRES_PASSWORD:"). It names the key and holds
     * no value, so it is taken out of the line too: a script that greps the configuration for the key and the empty placeholder
     * (grep -Fq 'spring.datasource.password=${SPRING_DATASOURCE_PASSWORD:}' application.properties) has this string left once the placeholder is gone, and
     * the assignment test would read the closing quote and the file name behind it as the value. The string comes out only when
     * (1) the opening quote sits in front of the key with no space or quote between them and the closing quote is the same character;
     * (2) what follows the closing quote is the end of the line, a backslash that ends the line, a space or one of ; | &amp; ) , ] } &lt; &gt;, and not a
     * plus sign (a concatenation continues the value); and
     * (3) the string is not itself the value of a password key (password='old.password=', password: "x-password:"): that value is a literal.
     * A value glued to the closing quote (KEY="value, KEY='value) and an assignment behind a string that is already closed ('start' KEY='value') stay in
     * the line and stay hits.
     */
    private static final Pattern QUOTED_KEY_ONLY = Pattern.compile(
            "(?i)(?<!password[\"']?\\s{0,3}[:=]\\s{0,8})([\"'])[^\\s\"']*password\\s*[:=]\\s*\\1(?!\\s*\\+)(?=$|\\\\$|[\\s;|&),\\]}<>])");
    private static final Pattern SQL_SECRET_LITERAL = Pattern.compile("(?i)\\bpassword\\s*(=\\s*)?'[^']+'");
    /** A python string literal: single or double quotes with backslash escapes, an optional r, b or u prefix. An f prefix is not accepted: an f-string runs code. */
    private static final String PY_STRING = "[rRbBuU]{0,2}(?:'(?:[^'\\\\]|\\\\.)*'|\"(?:[^\"\\\\]|\\\\.)*\")";
    /** A shell pattern: single quotes, or double quotes without an expansion ($ or a backtick) and without a backslash. */
    private static final String SH_PATTERN = "'[^']*'|\"[^\"$`\\\\]*\"";
    /** A statement start: the beginning of the line or a semicolon. */
    private static final String STATEMENT = "(^|;\\s*)";
    /** assert LITERAL not in EXPRESSION at the start of a statement: group 1 is the start, group 2 the literal. */
    private static final Pattern PY_ASSERT_NOT_IN = Pattern.compile(STATEMENT + "assert\\s+(" + PY_STRING + ")\\s+not\\s+in\\b");
    /** ... and LITERAL not in EXPRESSION: a further negative term of the same assert statement (group 1 is the literal). */
    private static final Pattern PY_AND_NOT_IN = Pattern.compile("\\band\\s+(" + PY_STRING + ")\\s+not\\s+in\\b");
    /** assertNotIn(LITERAL, ...) and self.assertNotIn(LITERAL, ...) at the start of a statement: group 1 is the start, group 2 the literal. */
    private static final Pattern PY_ASSERT_NOT_IN_CALL = Pattern.compile(STATEMENT + "(?:self\\.)?assertNotIn\\(\\s*(" + PY_STRING + ")\\s*,");
    /**
     * A negated grep that STARTS a statement (line start, or right behind ; &amp; | ( {): ! grep [flags] 'LITERAL' ... Group 2 holds the flags (one of them
     * must be quiet: -q, a letter group with q, --quiet or --silent, so that grep prints nothing), group 3 is the pattern.
     */
    private static final Pattern NEGATED_GREP = Pattern.compile(
            "(^|[;&|({]\\s*)!\\s+(?:grep|egrep|fgrep|rg)((?:\\s+(?:-[A-Za-z]+|--[a-z][a-z-]*(?:=\\S+)?))*)\\s+(" + SH_PATTERN + ")");
    private static final Pattern QUIET_FLAG = Pattern.compile("\\s-[A-Za-z]*q|\\s--(?:quiet|silent)\\b");

    /** True when position pos of s lies inside a quoted string (single or double quotes, a backslash escapes the next character). */
    private static boolean inQuotes(String s, int pos) {
        char q = 0;
        for (int i = 0; i < pos && i < s.length(); i++) {
            char c = s.charAt(i);
            if (q != 0) {
                if (c == '\\') {
                    i++;
                } else if (c == q) {
                    q = 0;
                }
            } else if (c == '\'' || c == '"') {
                q = c;
            }
        }
        return q != 0;
    }

    /** Index of the first stop character at or after from that is outside quotes and brackets; the length of s when there is none. */
    private static int topLevel(String s, int from, String stops) {
        char q = 0;
        int depth = 0;
        for (int i = from; i < s.length(); i++) {
            char c = s.charAt(i);
            if (q != 0) {
                if (c == '\\') {
                    i++;
                } else if (c == q) {
                    q = 0;
                }
            } else if (c == '\'' || c == '"') {
                q = c;
            } else if (c == '(' || c == '[' || c == '{') {
                depth++;
            } else if (c == ')' || c == ']' || c == '}') {
                depth = Math.max(0, depth - 1);
            } else if (depth == 0 && stops.indexOf(c) >= 0) {
                return i;
            }
        }
        return s.length();
    }

    /**
     * The text with the literal group of every match replaced by an empty string literal. A match that starts inside a quoted string is left alone:
     * the text of a statement inside a string (echo "assert ... not in ...") is data, not a statement.
     */
    private static String blank(String s, Pattern p, int literalGroup, boolean startGroup) {
        Matcher m = p.matcher(s);
        StringBuilder out = new StringBuilder();
        int last = 0;
        while (m.find()) {
            int keyword = startGroup ? m.end(1) : m.start();
            if (inQuotes(s, keyword)) {
                continue;
            }
            out.append(s, last, m.start(literalGroup)).append("''");
            last = m.end(literalGroup);
        }
        return out.append(s, last, s.length()).toString();
    }

    /** The negated greps of the line whose flags are quiet: the pattern replaced by an empty string. */
    private static String blankQuietNegatedGreps(String s) {
        Matcher m = NEGATED_GREP.matcher(s);
        StringBuilder out = new StringBuilder();
        int last = 0;
        while (m.find()) {
            if (inQuotes(s, m.end(1)) || !QUIET_FLAG.matcher(m.group(2)).find()) {
                continue;
            }
            out.append(s, last, m.start(3)).append("''");
            last = m.end(3);
        }
        return out.append(s, last, s.length()).toString();
    }

    /**
     * Takes out of a script line the LITERAL operand of a negative containment assertion, and only that operand: python
     * {@code assert LITERAL not in X} at the start of a statement (and each {@code and LITERAL not in Y} behind it, up to the assertion message or the
     * end of the statement), {@code assertNotIn(LITERAL, X)} and a quiet negated grep at the start of a statement ({@code ! grep -q 'LITERAL' file}).
     * A script that asserts a literal is absent holds no password: PRF4, 2026-10-18, scripts/check-contract.sh of a pack run asserted that the
     * repository does not contain the literal key=test. Everything else on the line stays: the expression behind {@code not in}, the assertion message,
     * the next statement, a positive assertion ({@code assert LITERAL in X}), a grep that is not negated or not quiet, and every other command (sed, awk,
     * echo, test, re.search) that has the literal before it. A statement inside a string, an f-string, a shell pattern with an expansion and any
     * syntax that is not recognised stay scanned.
     */
    static String withoutNegativeContainmentOperands(String t) {
        String s = blankQuietNegatedGreps(blank(t, PY_ASSERT_NOT_IN_CALL, 2, true));
        Matcher a = PY_ASSERT_NOT_IN.matcher(s);
        a.useAnchoringBounds(false);
        StringBuilder out = new StringBuilder();
        int last = 0;
        while (a.find()) {
            if (inQuotes(s, a.end(1))) {
                continue;
            }
            out.append(s, last, a.start(2)).append("''");
            int stmtEnd = topLevel(s, a.end(), ";");
            int messageStart = topLevel(s, a.end(), ";,");
            out.append(s, a.end(2), a.end());
            out.append(blank(s.substring(a.end(), messageStart), PY_AND_NOT_IN, 1, false));
            out.append(s, messageStart, stmtEnd);
            last = stmtEnd;
            a.region(stmtEnd, s.length());
        }
        return out.append(s, last, s.length()).toString();
    }

    /**
     * The redacted line when it holds a literal password value, otherwise null. {@code script} is true for a .sh file (negative containment
     * assertions are read there), {@code yaml} for a .yaml or .yml file (a value that begins with a comment is no value: {@code password:   # note}).
     */
    static String passwordValueIn(String line, boolean script, boolean yaml) {
        String t = line.strip();
        if (t.startsWith("#") || t.startsWith("//")) {
            return null;
        }
        String s = script ? withoutNegativeContainmentOperands(t) : t;
        s = QUOTED_KEY_ONLY.matcher(EMPTY_PLACEHOLDER.matcher(s).replaceAll("")).replaceAll("");
        Matcher m = ASSIGN.matcher(s);
        if (!m.find()) {
            return null;
        }
        if (yaml && m.group(1).startsWith("#")) {
            return null;    // a yaml key with nothing but a comment behind it has no value
        }
        String v = m.group(1).replaceAll("[,;]+$", "").strip();
        v = v.replaceAll("^[\"']|[\"']$", "").strip();
        boolean literalDefault = PLACEHOLDER_DEFAULT.matcher(v).find();
        if (!literalDefault && (v.isEmpty() || v.startsWith("$") || v.equals("null") || v.equals("~") || v.startsWith("`")
                || v.startsWith("{") || v.startsWith("[") || v.matches("(?i)true|false|yes|no|on|off"))) {
            return null;
        }
        return t.replaceAll("(?i)(password[\\w.\\-]*[\"']?\\s*[:=]\\s*).*", "$1<value>");
    }

    /**
     * Clause: "with no password of any kind in the repository". Configuration, script, SQL and compose files hold no literal password value
     * (an empty value or an environment placeholder such as ${SPRING_DATASOURCE_PASSWORD:} is fine, also inside a check script that greps for it:
     * a quoted string that ends right after the key and its sign carries no value; a placeholder WITH a default is a value, whatever follows it on
     * the line). A check script that asserts a literal is absent holds none: the literal operand of a negative containment assertion is not read
     * (see {@link #withoutNegativeContainmentOperands}). Java sources are covered by the SecureRandom test; documentation is not scanned.
     */
    @Test
    void noPasswordValueInConfigurationFiles() {
        List<String> hits = new ArrayList<>();
        for (Path p : Env.files(Project.root())) {
            String name = p.getFileName().toString().toLowerCase(Locale.ROOT);
            boolean text = TEXT_SUFFIXES.stream().anyMatch(name::endsWith) || name.startsWith(".env") || name.startsWith("compose")
                    || name.startsWith("docker-compose");
            if (!text || name.equals("mvnw") || name.equals("mvnw.cmd")) {
                continue;
            }
            String content;
            try {
                content = Files.readString(p);
            } catch (Exception e) {
                continue;
            }
            String rel = Project.root().relativize(p).toString();
            if (name.endsWith(".xml")) {
                Matcher m = XML_SECRET_ELEMENT.matcher(content);
                while (m.find()) {
                    hits.add(rel + ": <" + m.group(1) + "> has a literal value");
                }
                continue;
            }
            if (name.endsWith(".sql")) {
                Matcher m = SQL_SECRET_LITERAL.matcher(content);
                if (m.find()) {
                    hits.add(rel + ": SQL sets a literal password");
                }
                continue;
            }
            boolean script = name.endsWith(".sh");
            boolean yaml = name.endsWith(".yaml") || name.endsWith(".yml");
            int n = 0;
            for (String line : content.split("\\R")) {
                n++;
                String hit = passwordValueIn(line, script, yaml);
                if (hit != null) {
                    hits.add(rel + ":" + n + ": " + hit);
                }
            }
        }
        assertTrue(hits.isEmpty(), "a password value is committed in the repository: " + hits);
    }
}
