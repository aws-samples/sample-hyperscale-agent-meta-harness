package oracle;

import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;

/** Helpers for the REST API at /api/books (fields id, title, author, isbn). */
final class Api {
    private Api() {}

    static JsonElement parse(String body, String what) {
        try {
            return JsonParser.parseString(body == null ? "" : body);
        } catch (RuntimeException e) {
            return fail(what + " is not JSON (" + e.getMessage() + "): " + abbreviate(body));
        }
    }

    static JsonObject parseObject(String body, String what) {
        JsonElement e = parse(body, what);
        assertTrue(e.isJsonObject(), what + " is not a JSON object: " + abbreviate(body));
        return e.getAsJsonObject();
    }

    static JsonArray parseArray(String body, String what) {
        JsonElement e = parse(body, what);
        assertTrue(e.isJsonArray(), what + " is not a JSON array: " + abbreviate(body));
        return e.getAsJsonArray();
    }

    static String abbreviate(String s) {
        String b = s == null ? "" : s.replaceAll("\\s+", " ");
        return b.length() > 300 ? b.substring(0, 300) + "..." : b;
    }

    static Http.Resp postBook(Data.Book b) {
        JsonObject o = new JsonObject();
        o.addProperty("title", b.title());
        o.addProperty("author", b.author());
        o.addProperty("isbn", b.isbn());
        return Http.apiPostJson("/api/books", o.toString());
    }

    /** The id of a book object as text (the prompt does not fix its type: a number or a string both work). */
    static String idOf(JsonObject o, String what) {
        JsonElement e = o.get("id");
        assertTrue(e != null && !e.isJsonNull() && e.isJsonPrimitive(), what + " has no scalar field id: " + abbreviate(o.toString()));
        return e.getAsString();
    }

    static String text(JsonObject o, String field) {
        JsonElement e = o.get(field);
        return e == null || e.isJsonNull() || !e.isJsonPrimitive() ? null : e.getAsString();
    }

    /** True when the object carries the four fields and the three given values. */
    static boolean matches(JsonObject o, Data.Book b) {
        return b.title().equals(text(o, "title")) && b.author().equals(text(o, "author")) && b.isbn().equals(text(o, "isbn"))
                && o.has("id") && !o.get("id").isJsonNull();
    }

    /** The element of the list with this ISBN, or null. */
    static JsonObject findByIsbn(JsonArray list, String isbn) {
        for (JsonElement e : list) {
            if (e.isJsonObject() && isbn.equals(text(e.getAsJsonObject(), "isbn"))) {
                return e.getAsJsonObject();
            }
        }
        return null;
    }

    /**
     * Creates a book through POST /api/books and returns its id. Lenient about the response shape (the prompt fixes only that
     * the book is created): the id comes from the body, else from the Location header, else from the list. A non-2xx status fails.
     */
    static String createBook(Data.Book b) {
        Http.Resp r = postBook(b);
        assertTrue(r.ok2xx(), "POST /api/books must create the book (any 2xx), got " + r.snippet());
        try {
            JsonElement e = JsonParser.parseString(r.body() == null ? "" : r.body());
            if (e.isJsonObject() && e.getAsJsonObject().has("id") && !e.getAsJsonObject().get("id").isJsonNull()) {
                return e.getAsJsonObject().get("id").getAsString();
            }
        } catch (RuntimeException ignored) {
            // fall through to Location and the list
        }
        String loc = r.header("location");
        if (loc != null && !loc.isBlank()) {
            return loc.substring(loc.lastIndexOf('/') + 1);
        }
        Http.Resp list = Http.apiGet("/api/books");
        assertTrue(list.ok2xx(), "GET /api/books after the create: " + list.snippet());
        JsonObject found = findByIsbn(parseArray(list.body(), "GET /api/books"), b.isbn());
        assertTrue(found != null, "the book created through POST /api/books (" + r.snippet() + ") is not in GET /api/books");
        return idOf(found, "list entry");
    }

    /**
     * The id of some existing book, to learn the style of the ids (numbers or strings): the first book of the list when there is one, else a book
     * created for the purpose, else null (the list and the create are tested elsewhere).
     */
    static String anyKnownId() {
        Http.Resp list = Http.apiGet("/api/books");
        if (list.status() == 200) {
            try {
                JsonElement e = JsonParser.parseString(list.body() == null ? "" : list.body());
                if (e.isJsonArray() && e.getAsJsonArray().size() > 0 && e.getAsJsonArray().get(0).isJsonObject()) {
                    JsonElement id = e.getAsJsonArray().get(0).getAsJsonObject().get("id");
                    if (id != null && id.isJsonPrimitive()) {
                        return id.getAsString();
                    }
                }
            } catch (RuntimeException ignored) {
                // fall through
            }
        }
        try {
            return createBook(Data.fresh());
        } catch (AssertionError createIsBroken) {
            return null;
        }
    }

    /** An id no book has: far above any generated number, or a random UUID when ids are not numeric. */
    static String missingIdLike(String existingId) {
        if (existingId == null || existingId.matches("-?\\d+")) {
            return "987654321";
        }
        return java.util.UUID.randomUUID().toString();
    }
}
