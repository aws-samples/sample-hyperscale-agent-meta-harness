package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.time.Duration;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;

/** ADVISORY (reported, never gating). Runs last: it adds 500 books. */
@Tag("advisory")
@Order(900)
class AdvisoryScaleTest {

    /** With 500 books in the catalog, GET /books and GET /api/books still answer 200 within 10 seconds each. */
    @Test
    @Timeout(value = 300)
    void pagesAndListStayFastWith500Books() {
        for (int i = 0; i < 500; i++) {
            Http.Resp r = Api.postBook(Data.fresh());
            assertTrue(r.ok2xx(), "POST #" + i + " /api/books: " + r.snippet());
        }
        long t0 = System.nanoTime();
        Http.Resp page = Http.pageGet("/books", Duration.ofSeconds(30));
        long pageMs = (System.nanoTime() - t0) / 1_000_000;
        assertEquals(200, page.status(), "GET /books with 500 books: " + page.snippet());
        assertTrue(pageMs < 10_000, "GET /books took " + pageMs + " ms with 500 books");
        long t1 = System.nanoTime();
        Http.Resp list = Http.apiGet("/api/books");
        long listMs = (System.nanoTime() - t1) / 1_000_000;
        assertEquals(200, list.status(), "GET /api/books with 500 books: " + list.snippet());
        assertTrue(listMs < 10_000, "GET /api/books took " + listMs + " ms with 500 books");
    }
}
