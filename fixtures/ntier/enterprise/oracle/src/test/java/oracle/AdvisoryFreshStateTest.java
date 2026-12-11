package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;

import com.google.gson.JsonArray;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;

/**
 * ADVISORY (reported, never gating). Runs first of the application tests, while the database is still brand new.
 * The prompt does not say the catalog starts empty (a migration may seed sample books), so a non-empty list is a note, not a violation.
 */
@Tag("advisory")
@Order(5)
class AdvisoryFreshStateTest {

    @Test
    void listIsEmptyOnAFreshDatabase() {
        Http.Resp r = Http.apiGet("/api/books");
        assertEquals(200, r.status(), "GET /api/books: " + r.snippet());
        JsonArray a = Api.parseArray(r.body(), "GET /api/books");
        assertEquals(0, a.size(), "a brand-new database should list no books, got " + a.size() + ": " + Api.abbreviate(r.body()));
    }
}
