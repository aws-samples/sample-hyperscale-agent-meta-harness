package oracle;

import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Properties;

/** Direct JDBC access to the compose `db` (user app, no password: trust authentication), to read what the application stored. */
final class Db {
    private Db() {}

    static Connection connect() throws SQLException {
        Properties p = new Properties();
        p.setProperty("user", "app");
        p.setProperty("connectTimeout", "20");
        p.setProperty("socketTimeout", "60");
        return DriverManager.getConnection(Env.datasourceUrl(), p);
    }

    record Table(String schema, String name) {
        String quoted() {
            return "\"" + schema.replace("\"", "\"\"") + "\".\"" + name.replace("\"", "\"\"") + "\"";
        }
    }

    /** Every base table outside the system schemas. */
    static List<Table> tables(Connection c) throws SQLException {
        List<Table> out = new ArrayList<>();
        try (Statement s = c.createStatement();
                ResultSet rs = s.executeQuery("SELECT table_schema, table_name FROM information_schema.tables "
                        + "WHERE table_type = 'BASE TABLE' AND table_schema NOT IN ('pg_catalog', 'information_schema') "
                        + "ORDER BY table_schema, table_name")) {
            while (rs.next()) {
                out.add(new Table(rs.getString(1), rs.getString(2)));
            }
        }
        return out;
    }

    /**
     * For each needle, the first table whose rows (each row as JSON text) contain it, or null. Also returns, under the key "tables", a listing
     * of the scanned tables with their row counts (for failure messages).
     */
    static Map<String, String> scan(String... needles) throws SQLException {
        Map<String, String> found = new LinkedHashMap<>();
        for (String n : needles) {
            found.put(n, null);
        }
        StringBuilder listing = new StringBuilder();
        try (Connection c = connect()) {
            for (Table t : tables(c)) {
                int rows = 0;
                try (Statement s = c.createStatement()) {
                    s.setFetchSize(500);
                    try (ResultSet rs = s.executeQuery("SELECT row_to_json(t)::text FROM " + t.quoted() + " t")) {
                        while (rs.next()) {
                            rows++;
                            String json = rs.getString(1);
                            for (Map.Entry<String, String> e : found.entrySet()) {
                                if (e.getValue() == null && json.contains(e.getKey())) {
                                    e.setValue(t.schema() + "." + t.name());
                                }
                            }
                        }
                    }
                }
                listing.append(t.schema()).append('.').append(t.name()).append('=').append(rows).append(" rows; ");
            }
        }
        found.put("tables", listing.toString());
        return found;
    }
}
