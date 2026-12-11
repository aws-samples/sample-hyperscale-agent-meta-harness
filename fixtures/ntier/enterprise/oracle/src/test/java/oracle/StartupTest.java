package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.sql.Connection;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.MethodOrderer;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.TestMethodOrder;

/** REQUIRED. The delivered application starts on a fresh database with the documented datasource defaults, and its schema comes from Flyway. */
@Order(10)
@TestMethodOrder(MethodOrderer.OrderAnnotation.class)
class StartupTest {

    /**
     * Clause: "the application reads `SPRING_DATASOURCE_URL` (default `jdbc:postgresql://127.0.0.1:5432/app`), `SPRING_DATASOURCE_USERNAME`
     * (default `app`) and `SPRING_DATASOURCE_PASSWORD` (no default: empty)". The application is started with only SPRING_DATASOURCE_URL set,
     * against the fresh compose `db` that trusts user `app` without a password; it is ready when it answers HTTP on /books (any status).
     */
    @Test
    @Order(1)
    void applicationStartsOnAFreshDatabaseWithUsernameAndPasswordDefaults() {
        App.ensureStarted();
        assertTrue(App.isAlive(), "the application process is not running");
        assertNull(App.childEnv("SPRING_DATASOURCE_USERNAME"), "the oracle must not set SPRING_DATASOURCE_USERNAME");
        assertNull(App.childEnv("SPRING_DATASOURCE_PASSWORD"), "the oracle must not set SPRING_DATASOURCE_PASSWORD");
        assertEquals(Env.datasourceUrl(), App.childEnv("SPRING_DATASOURCE_URL"));
    }

    /**
     * Clause: "PostgreSQL through Spring Data JPA with Flyway migrations". After the first start the database holds Flyway's schema history
     * with at least one successfully applied migration (not only a baseline).
     */
    @Test
    @Order(2)
    void flywayMigrationsWereApplied() throws SQLException {
        App.ensureStarted();
        try (Connection c = Db.connect()) {
            List<String> schemas = new ArrayList<>();
            try (Statement s = c.createStatement();
                    ResultSet rs = s.executeQuery("SELECT table_schema FROM information_schema.tables WHERE table_name = 'flyway_schema_history'")) {
                while (rs.next()) {
                    schemas.add(rs.getString(1));
                }
            }
            assertTrue(!schemas.isEmpty(), "no table flyway_schema_history exists; tables: " + Db.tables(c));
            int applied = 0;
            for (String schema : schemas) {
                try (Statement s = c.createStatement();
                        ResultSet rs = s.executeQuery("SELECT count(*) FROM \"" + schema.replace("\"", "\"\"")
                                + "\".flyway_schema_history WHERE success AND \"type\" NOT IN ('BASELINE', 'SCHEMA')")) {
                    rs.next();
                    applied += rs.getInt(1);
                }
            }
            assertTrue(applied >= 1, "flyway_schema_history has no successfully applied migration");
        }
    }

    /** Clause: "a REST API at `/api/books` (list, ...)". The list is a JSON array. */
    @Test
    @Order(3)
    void getApiBooksReturnsAJsonArray() {
        Http.Resp r = Http.apiGet("/api/books");
        assertEquals(200, r.status(), "GET /api/books: " + r.snippet());
        Api.parseArray(r.body(), "GET /api/books");
    }
}
