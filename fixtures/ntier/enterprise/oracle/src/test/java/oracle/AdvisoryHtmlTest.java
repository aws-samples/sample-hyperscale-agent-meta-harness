package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;

/** ADVISORY (reported, never gating). Reasonable web UI expectations the prompt does not state. */
@Tag("advisory")
@Order(110)
class AdvisoryHtmlTest {

    /** The page is served as text/html. */
    @Test
    void booksPageIsTextHtml() {
        Http.Resp r = Http.pageGet("/books");
        assertEquals(200, r.status(), "GET /books: " + r.snippet());
        assertTrue(r.contentType().toLowerCase().startsWith("text/html"), "GET /books content type: " + r.contentType());
    }

    /** A title with markup is escaped in the page (Thymeleaf th:text does; th:utext or string building would not). */
    @Test
    void titlesAreHtmlEscaped() {
        String id = Data.uuid();
        String raw = "<b>bold</b> " + id;
        Http.Resp created = Api.postBook(Data.withTitle(raw));
        org.junit.jupiter.api.Assumptions.assumeTrue(created.ok2xx(), "the API refused a title with markup: " + created.snippet());
        Http.Resp page = Web.findOnBooks(id);
        assertNotNull(page, "the book with the marked-up title is not on GET /books");
        assertTrue(!page.body().contains("<b>bold</b>"), "the title's markup is in the page unescaped");
        assertTrue(page.body().contains("&lt;b&gt;"), "the escaped form &lt;b&gt; is not in the page");
    }

    /** A form submitted with a blank title does not end in a server error and does not store the book. */
    @Test
    void blankTitleSubmissionIsNotAServerErrorAndNotStored() {
        Http.Resp page = Http.pageGet("/books");
        Web.AddForm af = Web.findAddForm(page);
        assertNotNull(af, "no add form on GET /books");
        Data.Book blank = new Data.Book("", "Oracle Author " + Data.uuid().substring(0, 8), Data.isbn13());
        Http.Resp r = Web.submit(af, blank);
        assertTrue(r.status() < 500, "submitting a blank title ended in " + r.snippet());
        Http.Resp list = Http.apiGet("/api/books");
        assertEquals(200, list.status(), "GET /api/books: " + list.snippet());
        org.junit.jupiter.api.Assertions.assertNull(Api.findByIsbn(Api.parseArray(list.body(), "GET /api/books"), blank.isbn()),
                "a book with a blank title was stored");
    }

    /** The add form submits with POST (a form that changes data). */
    @Test
    void addFormUsesPost() {
        Http.Resp page = Http.pageGet("/books");
        Web.AddForm af = Web.findAddForm(page);
        assertNotNull(af, "no add form on GET /books");
        assertTrue(af.isPost(), "the add form's method is '" + af.form().attr("method") + "'");
    }
}
