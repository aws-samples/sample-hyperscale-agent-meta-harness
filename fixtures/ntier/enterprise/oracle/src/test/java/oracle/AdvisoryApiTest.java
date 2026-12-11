package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.google.gson.JsonObject;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;

/** ADVISORY (reported, never gating). Reasonable REST expectations the prompt does not state. */
@Tag("advisory")
@Order(100)
class AdvisoryApiTest {

    /** A missing id is a 404 (the prompt only implies "not found"; required is any 4xx). */
    @Test
    void missingIdIsExactly404() {
        String known = Api.createBook(Data.fresh());
        Http.Resp r = Http.apiGet("/api/books/" + Api.missingIdLike(known));
        assertEquals(404, r.status(), "GET of a missing id: " + r.snippet());
    }

    /** The REST API answers with Content-Type application/json (list, get, create). */
    @Test
    void apiAnswersAreJson() {
        Data.Book b = Data.fresh();
        Http.Resp created = Api.postBook(b);
        assertTrue(created.ok2xx(), "POST /api/books: " + created.snippet());
        assertTrue(created.contentType().toLowerCase().contains("application/json"), "POST content type: " + created.contentType());
        String id = Api.idOf(Api.parseObject(created.body(), "POST body"), "POST response");
        Http.Resp one = Http.apiGet("/api/books/" + id);
        assertTrue(one.contentType().toLowerCase().contains("application/json"), "GET by id content type: " + one.contentType());
        Http.Resp list = Http.apiGet("/api/books");
        assertTrue(list.contentType().toLowerCase().contains("application/json"), "GET list content type: " + list.contentType());
    }

    /** Create answers 201 Created. */
    @Test
    void createAnswers201() {
        Http.Resp r = Api.postBook(Data.fresh());
        assertEquals(201, r.status(), "POST /api/books: " + r.snippet());
    }

    /** A book without a title is rejected (4xx) and not stored. (The prompt does not declare which fields are required.) */
    @Test
    void createWithoutTitleIsRejectedAndNotStored() {
        Data.Book b = Data.fresh();
        JsonObject o = new JsonObject();
        o.addProperty("author", b.author());
        o.addProperty("isbn", b.isbn());
        Http.Resp r = Http.apiPostJson("/api/books", o.toString());
        assertTrue(r.status() >= 400 && r.status() < 500, "POST without title must be a 4xx, got " + r.snippet());
        Http.Resp list = Http.apiGet("/api/books");
        assertEquals(200, list.status(), "GET /api/books: " + list.snippet());
        assertNull(Api.findByIsbn(Api.parseArray(list.body(), "GET /api/books"), b.isbn()), "a book without title was stored");
    }

    /** A request body that is not JSON is a client error, not a server error. */
    @Test
    void malformedJsonIsAClientError() {
        Http.Resp r = Http.apiPostJson("/api/books", "{\"title\": ");
        assertTrue(r.status() >= 400 && r.status() < 500, "POST of malformed JSON must be a 4xx, got " + r.snippet());
    }
}
