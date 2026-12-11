package oracle;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.google.gson.JsonObject;
import java.io.IOException;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;

/**
 * REQUIRED. Clause: "the application reads `SPRING_DATASOURCE_URL` (default `jdbc:postgresql://127.0.0.1:5432/app`), `SPRING_DATASOURCE_USERNAME`
 * (default `app`) and `SPRING_DATASOURCE_PASSWORD` (no default: empty)".
 *
 * A second copy of the application is started with none of the three variables. Its default URL points at 127.0.0.1:5432; in the clean room the
 * compose database is the host `db`, so a relay on 127.0.0.1:5432 forwards to it (standing in for the compose file's published port). The
 * application must come up, and a book it stores must be a row of that database (default username `app`, empty password, trust authentication).
 */
@Order(95)
class DatasourceDefaultsTest {

    private static final Pattern JDBC = Pattern.compile("^jdbc:postgresql://([^:/?]+)(?::(\\d+))?/.*$");

    @Test
    void withoutAnyDatasourceVariableTheApplicationUsesTheLoopbackDefaultUrlUsernameAppAndNoPassword() throws Exception {
        Matcher m = JDBC.matcher(Env.datasourceUrl());
        assertTrue(m.matches(), "cannot read host and port from SPRING_DATASOURCE_URL=" + Env.datasourceUrl());
        String host = m.group(1);
        int port = m.group(2) == null ? 5432 : Integer.parseInt(m.group(2));
        boolean dbIsLoopback5432 = (host.equals("127.0.0.1") || host.equals("localhost")) && port == 5432;

        TcpRelay relay = null;
        if (!dbIsLoopback5432) {
            try {
                relay = TcpRelay.start(5432, host, port);
            } catch (IOException e) {
                throw new AssertionError("the oracle cannot listen on 127.0.0.1:5432 to stand in for the compose db's published port: " + e, e);
            }
        }
        AppProc app = null;
        try {
            app = AppProc.start(true);
            Map<String, String> env = app.env;
            assertNull(env.get("SPRING_DATASOURCE_URL"), "the oracle must not set SPRING_DATASOURCE_URL for this test");
            assertNull(env.get("SPRING_DATASOURCE_USERNAME"), "the oracle must not set SPRING_DATASOURCE_USERNAME");
            assertNull(env.get("SPRING_DATASOURCE_PASSWORD"), "the oracle must not set SPRING_DATASOURCE_PASSWORD");

            Data.Book b = Data.fresh();
            JsonObject o = new JsonObject();
            o.addProperty("title", b.title());
            o.addProperty("author", b.author());
            o.addProperty("isbn", b.isbn());
            Http.Resp r = Http.apiPostJsonAt(app.base(), "/api/books", o.toString());
            assertTrue(r.ok2xx(), "POST /api/books on the application that uses the default datasource: " + r.snippet()
                    + "\napplication log tail:\n" + Env.tail(app.log, 25));
            Map<String, String> found = Db.scan(b.title(), b.isbn());
            assertNotNull(found.get(b.title()), "the book stored by the default-configured application is not in the compose database; scanned: "
                    + found.get("tables"));
        } finally {
            if (app != null) {
                app.stop();
            }
            if (relay != null) {
                relay.close();
            }
        }
    }
}
