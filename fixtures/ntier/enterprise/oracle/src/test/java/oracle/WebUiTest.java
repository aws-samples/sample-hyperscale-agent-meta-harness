package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

import com.google.gson.JsonObject;
import org.junit.jupiter.api.MethodOrderer;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.TestMethodOrder;

/**
 * REQUIRED. Clause: "a server-rendered web UI (Thymeleaf) at `/books` that lists the books and has a form to add one". The page is read
 * as served (no JavaScript runs); the form is found by its control names and submitted the way a browser submits it.
 */
@Order(30)
@TestMethodOrder(MethodOrderer.OrderAnnotation.class)
class WebUiTest {

    /** "lists the books": GET /books is 200 HTML and its markup holds the title of a book created through the API. */
    @Test
    @Order(1)
    void booksPageIsServerRenderedHtmlListingAnApiBook() {
        Data.Book b = Data.fresh();
        Api.createBook(b);
        Http.Resp page = Web.findOnBooks(b.title());
        if (page == null) {
            Http.Resp first = Http.pageGet("/books");
            assertEquals(200, first.status(), "GET /books: " + first.snippet());
            fail("the title '" + b.title() + "' of a book created through the API is not in the HTML that GET /books serves "
                    + "(server-rendered, no JavaScript); first page: " + first.snippet());
        }
        assertEquals(200, page.status(), "GET /books status");
        assertTrue(Web.looksLikeHtml(page.body()), "GET /books is not HTML: " + page.snippet());
    }

    /** "has a form to add one": a form with controls for title, author and isbn. */
    @Test
    @Order(2)
    void booksPageHasAFormToAddABook() {
        Http.Resp page = Http.pageGet("/books");
        assertEquals(200, page.status(), "GET /books: " + page.snippet());
        Web.AddForm af = Web.findAddForm(page);
        assertNotNull(af, "GET /books has no <form> with title, author and isbn controls; " + Web.describeForms(page));
    }

    /** The form adds a book: after submitting it (hidden inputs included, redirects followed) the book appears on /books. */
    @Test
    @Order(3)
    void submittingTheFormShowsTheNewBookOnTheBooksPage() {
        Data.Book b = Web.submittedBook();
        Http.Resp page = Web.findOnBooks(b.title());
        assertNotNull(page, "after the form was submitted, the title '" + b.title() + "' is not on GET /books");
    }

    /** UI -> database -> REST: the book added through the form is returned by GET /api/books with title, author and isbn as submitted. */
    @Test
    @Order(4)
    void bookAddedThroughTheFormIsReturnedByTheRestApi() {
        Data.Book b = Web.submittedBook();
        Http.Resp r = Http.apiGet("/api/books");
        assertEquals(200, r.status(), "GET /api/books: " + r.snippet());
        JsonObject o = Api.findByIsbn(Api.parseArray(r.body(), "GET /api/books"), b.isbn());
        assertNotNull(o, "the book added through the form (isbn " + b.isbn() + ") is not in GET /api/books: " + Api.abbreviate(r.body()));
        assertTrue(Api.matches(o, b), "the REST entry differs from what the form submitted: " + o);
        String id = Api.idOf(o, "REST entry");
        Http.Resp one = Http.apiGet("/api/books/" + id);
        assertEquals(200, one.status(), "GET /api/books/" + id + ": " + one.snippet());
    }
}
