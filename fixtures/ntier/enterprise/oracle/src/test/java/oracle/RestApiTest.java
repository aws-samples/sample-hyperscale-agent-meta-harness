package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.google.gson.JsonObject;
import org.junit.jupiter.api.MethodOrderer;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.TestMethodOrder;

/**
 * REQUIRED. Clause: "a REST API at `/api/books` (list, get by id, create; fields id, title, author, isbn)". Strict about the paths and the four
 * field names; tolerant about the create status (any 2xx), the type of the id and the order of the list.
 */
@Order(20)
@TestMethodOrder(MethodOrderer.OrderAnnotation.class)
class RestApiTest {

    /** "create": POST /api/books with title, author and isbn creates a book (2xx) whose body carries id, title, author and isbn. */
    @Test
    @Order(1)
    void postCreatesABookAndReturnsItsFields() {
        Data.Book b = Data.fresh();
        Http.Resp r = Api.postBook(b);
        assertTrue(r.ok2xx(), "POST /api/books: " + r.snippet());
        JsonObject o = Api.parseObject(r.body(), "POST /api/books response body");
        Api.idOf(o, "POST /api/books response");
        assertEquals(b.title(), Api.text(o, "title"), "title in " + Api.abbreviate(r.body()));
        assertEquals(b.author(), Api.text(o, "author"), "author in " + Api.abbreviate(r.body()));
        assertEquals(b.isbn(), Api.text(o, "isbn"), "isbn in " + Api.abbreviate(r.body()));
    }

    /** "get by id": GET /api/books/{id} returns the created book with the four fields. */
    @Test
    @Order(2)
    void getByIdReturnsTheCreatedBook() {
        Data.Book b = Data.fresh();
        String id = Api.createBook(b);
        Http.Resp r = Http.apiGet("/api/books/" + id);
        assertEquals(200, r.status(), "GET /api/books/" + id + ": " + r.snippet());
        JsonObject o = Api.parseObject(r.body(), "GET /api/books/" + id);
        assertEquals(id, Api.idOf(o, "GET /api/books/" + id), "id");
        assertEquals(b.title(), Api.text(o, "title"), "title in " + Api.abbreviate(r.body()));
        assertEquals(b.author(), Api.text(o, "author"), "author in " + Api.abbreviate(r.body()));
        assertEquals(b.isbn(), Api.text(o, "isbn"), "isbn in " + Api.abbreviate(r.body()));
    }

    /** "list": GET /api/books includes the created book with all four fields. */
    @Test
    @Order(3)
    void listIncludesTheCreatedBook() {
        Data.Book b = Data.fresh();
        String id = Api.createBook(b);
        Http.Resp r = Http.apiGet("/api/books");
        assertEquals(200, r.status(), "GET /api/books: " + r.snippet());
        JsonObject o = Api.findByIsbn(Api.parseArray(r.body(), "GET /api/books"), b.isbn());
        assertNotNull(o, "the book with isbn " + b.isbn() + " (id " + id + ") is not in GET /api/books: " + Api.abbreviate(r.body()));
        assertTrue(Api.matches(o, b), "list entry differs from the created book: " + o);
        assertEquals(id, Api.idOf(o, "list entry"), "id of the list entry");
    }

    /**
     * "get by id" for an id no book has: a client error (4xx), never a server error. (Exactly 404 is an advisory expectation: the prompt does
     * not fix the status.)
     */
    @Test
    @Order(4)
    void getMissingIdIsAClientErrorNotAServerError() {
        String missing = Api.missingIdLike(Api.anyKnownId());
        Http.Resp r = Http.apiGet("/api/books/" + missing);
        assertTrue(r.status() >= 400 && r.status() < 500, "GET /api/books/" + missing + " (no such book) must be a 4xx, got " + r.snippet());
    }
}
