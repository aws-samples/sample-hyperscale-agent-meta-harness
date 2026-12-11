package oracle;

import static org.junit.jupiter.api.Assertions.assertNotNull;

import java.sql.SQLException;
import java.util.Map;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;

/**
 * REQUIRED. Clause: "PostgreSQL through Spring Data JPA". A book created through the REST API is a row of the compose PostgreSQL database
 * (read over JDBC as user app: every base table outside the system schemas is scanned as JSON text for the unique title and isbn).
 */
@Order(40)
class DatabaseTest {

    @Test
    void booksCreatedThroughTheApiAreStoredInPostgresql() throws SQLException {
        Data.Book b = Data.fresh();
        Api.createBook(b);
        Map<String, String> found = Db.scan(b.title(), b.isbn());
        assertNotNull(found.get(b.title()), "the unique title '" + b.title() + "' is in no row of the database; scanned: " + found.get("tables"));
        assertNotNull(found.get(b.isbn()), "the unique isbn " + b.isbn() + " is in no row of the database; scanned: " + found.get("tables"));
    }
}
