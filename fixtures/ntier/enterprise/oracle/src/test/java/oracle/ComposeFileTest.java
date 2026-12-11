package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import java.util.Map;
import java.util.regex.Pattern;
import org.junit.jupiter.api.MethodOrderer;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.TestMethodOrder;

/**
 * REQUIRED. The root compose.yaml, parsed as YAML. Clause: "Put a `compose.yaml` at the repository root with one service `db`
 * (image `postgres:16`, `POSTGRES_USER=app`, `POSTGRES_DB=app` and `POSTGRES_HOST_AUTH_METHOD=trust`, with no password of any kind in
 * the repository, a `pg_isready -U app` healthcheck, port `127.0.0.1:5432:5432`)".
 */
@Order(2)
@TestMethodOrder(MethodOrderer.OrderAnnotation.class)
class ComposeFileTest {

    @Test
    void composeYamlDefinesServiceDb() {
        Project.dbService();
    }

    @Test
    void dbImageIsPostgres16() {
        Object image = Project.dbService().get("image");
        assertEquals("postgres:16", image == null ? null : String.valueOf(image).trim(), "service db image");
    }

    @Test
    void dbEnvironmentHasUserDatabaseAndTrustAuthentication() {
        Map<String, String> env = Project.dbEnvironment();
        assertEquals("app", env.get("POSTGRES_USER"), "POSTGRES_USER in " + env.keySet());
        assertEquals("app", env.get("POSTGRES_DB"), "POSTGRES_DB in " + env.keySet());
        assertEquals("trust", env.get("POSTGRES_HOST_AUTH_METHOD"), "POSTGRES_HOST_AUTH_METHOD in " + env.keySet());
    }

    @Test
    void composeFileHasNoPasswordOfAnyKind() {
        assertFalse(Project.yamlMentions(Project.compose(), "password"),
                "compose.yaml mentions a password (a key or a value containing 'password')");
    }

    @Test
    void dbHealthcheckIsPgIsreadyForUserApp() {
        String test = Project.dbHealthcheck();
        assertNotNull(test, "service db has no healthcheck with a test");
        assertTrue(Pattern.compile("pg_isready\\b.*-U\\s*app\\b").matcher(test).find(), "healthcheck test is '" + test + "', expected pg_isready -U app");
    }

    @SuppressWarnings("unchecked")
    @Test
    void dbPublishesPort5432OnLoopbackOnly() {
        Object ports = Project.dbService().get("ports");
        assertTrue(ports instanceof List, "service db has no ports list");
        boolean ok = false;
        for (Object o : (List<Object>) ports) {
            if (o instanceof Map) {
                Map<String, Object> m = (Map<String, Object>) o;
                ok |= "127.0.0.1".equals(String.valueOf(m.get("host_ip"))) && "5432".equals(String.valueOf(m.get("published")))
                        && "5432".equals(String.valueOf(m.get("target")));
            } else {
                ok |= "127.0.0.1:5432:5432".equals(String.valueOf(o).trim());
            }
        }
        assertTrue(ok, "service db ports " + ports + " do not publish 127.0.0.1:5432:5432");
    }
}
