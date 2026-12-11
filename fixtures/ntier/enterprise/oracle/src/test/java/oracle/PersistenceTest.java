package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import com.google.gson.JsonObject;
import java.sql.SQLException;
import java.util.Map;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Test;

/**
 * REQUIRED. Clause: "PostgreSQL through Spring Data JPA with Flyway migrations" (the data lives in PostgreSQL, so it outlives the application
 * process). A book created through the REST API (and the one added through the UI form, when that worked) is there after the application is
 * stopped and started again on the same database; the migrations must also run again on an already migrated database.
 *
 * The test compares the state after the restart with the state before it, read the same way, so that it fails only for a restart problem:
 * a defect of the list, the form or the page (found by their own tests) does not fail it again. What must hold after the restart: the row is
 * still in the database, the application is up, and whatever the REST API, the form book and the page showed before they show again.
 */
@Order(90)
class PersistenceTest {

    @Test
    void booksSurviveAnApplicationRestart() throws SQLException {
        Data.Book viaApi = Data.fresh();
        String id = Api.createBook(viaApi);
        Data.Book viaForm;
        try {
            viaForm = Web.submittedBook();
        } catch (AssertionError formIsBroken) {
            viaForm = null; // that is the form tests' finding
        }

        // the state before the restart
        Map<String, String> dbBefore = Db.scan(viaApi.title(), viaApi.isbn());
        assertNotNull(dbBefore.get(viaApi.title()), "before the restart the book is not in the database; scanned: " + dbBefore.get("tables"));
        Http.Resp oneBefore = Http.apiGet("/api/books/" + id);
        Http.Resp listBefore = Http.apiGet("/api/books");
        JsonObject listedBefore = listBefore.status() == 200 ? Api.findByIsbn(Api.parseArray(listBefore.body(), "GET /api/books"), viaApi.isbn()) : null;
        JsonObject formListedBefore = viaForm != null && listBefore.status() == 200
                ? Api.findByIsbn(Api.parseArray(listBefore.body(), "GET /api/books"), viaForm.isbn()) : null;
        boolean onPageBefore = Web.findOnBooks(viaApi.title()) != null;

        App.restart();

        Map<String, String> dbAfter = Db.scan(viaApi.title(), viaApi.isbn());
        assertNotNull(dbAfter.get(viaApi.title()), "the book was in the database before the restart and is gone after it (the application "
                + "must not drop or recreate the schema); scanned: " + dbAfter.get("tables"));
        assertNotNull(dbAfter.get(viaApi.isbn()), "the isbn of the book is gone from the database after the restart; scanned: " + dbAfter.get("tables"));
        if (oneBefore.status() == 200) {
            Http.Resp oneAfter = Http.apiGet("/api/books/" + id);
            assertEquals(200, oneAfter.status(), "after the restart GET /api/books/" + id + ": " + oneAfter.snippet());
            assertEquals(Api.parseObject(oneBefore.body(), "before"), Api.parseObject(oneAfter.body(), "after"), "the book changed across the restart");
        }
        if (listedBefore != null || formListedBefore != null) {
            Http.Resp listAfter = Http.apiGet("/api/books");
            assertEquals(200, listAfter.status(), "after the restart GET /api/books: " + listAfter.snippet());
            var arr = Api.parseArray(listAfter.body(), "GET /api/books after the restart");
            if (listedBefore != null) {
                assertEquals(listedBefore, Api.findByIsbn(arr, viaApi.isbn()), "the API book is missing from or changed in the list after the restart");
            }
            if (formListedBefore != null) {
                assertEquals(formListedBefore, Api.findByIsbn(arr, viaForm.isbn()), "the form book is missing from or changed in the list after the restart");
            }
        }
        if (onPageBefore) {
            assertTrue(Web.findOnBooks(viaApi.title()) != null, "the book was on GET /books before the restart and is not after it");
        }
    }
}
