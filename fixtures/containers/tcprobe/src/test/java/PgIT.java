import java.security.SecureRandom;
import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.ResultSet;
import java.util.HexFormat;
import org.junit.jupiter.api.Test;
import org.testcontainers.junit.jupiter.Container;
import org.testcontainers.junit.jupiter.Testcontainers;
import org.testcontainers.postgresql.PostgreSQLContainer;

import static org.junit.jupiter.api.Assertions.assertEquals;

@Testcontainers
class PgIT {
    static String pw() {
        byte[] b = new byte[16];
        new SecureRandom().nextBytes(b);
        return HexFormat.of().formatHex(b);
    }

    @Container
    static PostgreSQLContainer pg = new PostgreSQLContainer("postgres:16").withDatabaseName("app").withUsername("app").withPassword(pw());

    @Test
    void connects() throws Exception {
        System.out.println("TCPROBE host=" + pg.getHost() + " port=" + pg.getMappedPort(5432) + " url=" + pg.getJdbcUrl());
        try (Connection c = DriverManager.getConnection(pg.getJdbcUrl(), pg.getUsername(), pg.getPassword());
             ResultSet rs = c.createStatement().executeQuery("select version()")) {
            rs.next();
            System.out.println("TCPROBE " + rs.getString(1));
            assertEquals(1, rs.getRow());
        }
    }

    @Test
    void secondConnection() throws Exception {
        try (Connection c = DriverManager.getConnection(pg.getJdbcUrl(), pg.getUsername(), pg.getPassword());
             ResultSet rs = c.createStatement().executeQuery("select 41 + 1")) {
            rs.next();
            assertEquals(42, rs.getInt(1));
        }
    }
}
