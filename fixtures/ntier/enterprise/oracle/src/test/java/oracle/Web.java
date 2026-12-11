package oracle;

import static org.junit.jupiter.api.Assertions.assertTrue;

import java.net.URI;
import java.time.Duration;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Deque;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import org.jsoup.Connection;
import org.jsoup.Jsoup;
import org.jsoup.nodes.Document;
import org.jsoup.nodes.Element;
import org.jsoup.nodes.FormElement;

/** Helpers for the server-rendered UI at /books: finding a text on the (possibly paged) list and the form that adds a book. */
final class Web {
    private Web() {}

    /** The add form of a page and the names of its title, author and isbn controls. */
    record AddForm(FormElement form, String titleName, String authorName, String isbnName, URI pageUri) {
        URI action() {
            String a = form.absUrl("action");
            return a == null || a.isBlank() ? pageUri : URI.create(a);
        }

        boolean isPost() {
            return "post".equalsIgnoreCase(form.attr("method").trim());
        }
    }

    static boolean looksLikeHtml(String body) {
        return body != null && body.toLowerCase(Locale.ROOT).matches("(?s).*<\\s*(html|body|!doctype|table|ul|ol|form|div)\\b.*");
    }

    /**
     * GET /books and look for the needle in the HTML text (as served: no JavaScript runs). When the first page does not hold it and the page links to
     * other pages of the list (an anchor whose href has `page=`), the pages are followed (at most 60). Returns the response that holds it, or null.
     */
    static Http.Resp findOnBooks(String needle) {
        Http.Resp first = Http.pageGet("/books");
        if (first.ok2xx() && first.body() != null && first.body().contains(needle)) {
            return first;
        }
        if (!first.ok2xx() || first.body() == null) {
            return null;
        }
        Set<String> seen = new HashSet<>();
        Deque<Http.Resp> queue = new ArrayDeque<>();
        queue.add(first);
        seen.add(first.uri().toString());
        int fetched = 0;
        while (!queue.isEmpty() && fetched < 60) {
            Http.Resp page = queue.poll();
            Document doc = Jsoup.parse(page.body(), page.uri().toString());
            for (Element a : doc.select("a[href*=\"page=\"]")) {
                String abs = a.absUrl("href");
                if (abs.isBlank() || !seen.add(abs) || !abs.startsWith(App.base())) {
                    continue;
                }
                Http.Resp next = Http.pageGet(abs, Duration.ofSeconds(60));
                fetched++;
                if (next.ok2xx() && next.body() != null) {
                    if (next.body().contains(needle)) {
                        return next;
                    }
                    queue.add(next);
                }
            }
        }
        return null;
    }

    /** The first form of the page that has controls for a title, an author and an isbn (names match ignoring case), or null. */
    static AddForm findAddForm(Http.Resp page) {
        Document doc = Jsoup.parse(page.body(), page.uri().toString());
        for (FormElement f : doc.select("form").forms()) {
            List<Element> controls = new ArrayList<>();
            for (Element e : f.elements()) {
                String type = e.attr("type").toLowerCase(Locale.ROOT);
                if (e.hasAttr("name") && !e.attr("name").isBlank()
                        && !List.of("hidden", "submit", "button", "image", "reset").contains(type)) {
                    controls.add(e);
                }
            }
            String t = pick(controls, "title");
            String a = pick(controls, "author");
            String i = pick(controls, "isbn");
            if (t != null && a != null && i != null) {
                return new AddForm(f, t, a, i, page.uri());
            }
        }
        return null;
    }

    /** Describes the forms of a page for a failure message. */
    static String describeForms(Http.Resp page) {
        Document doc = Jsoup.parse(page.body(), page.uri().toString());
        StringBuilder sb = new StringBuilder();
        for (FormElement f : doc.select("form").forms()) {
            sb.append("form[method=").append(f.attr("method")).append(" action=").append(f.attr("action")).append(" controls=");
            for (Element e : f.elements()) {
                sb.append(e.attr("name")).append('(').append(e.attr("type")).append(") ");
            }
            sb.append("] ");
        }
        return sb.length() == 0 ? "the page has no <form>" : sb.toString();
    }

    private static String pick(List<Element> controls, String word) {
        for (Element e : controls) {
            if (e.attr("name").equalsIgnoreCase(word)) {
                return e.attr("name");
            }
        }
        for (Element e : controls) {
            if (e.attr("name").toLowerCase(Locale.ROOT).contains(word)) {
                return e.attr("name");
            }
        }
        return null;
    }

    /**
     * Submits the form as a browser does with the three values: every control of the form keeps its default (hidden inputs such as a CSRF token,
     * selects, text areas), the title, author and isbn controls get the values. The form's method and action are used; an empty action is the page itself.
     * Redirects are followed. Returns the final response.
     */
    static Http.Resp submit(AddForm af, Data.Book b) {
        List<String[]> fields = new ArrayList<>();
        for (Connection.KeyVal kv : af.form().formData()) {
            String k = kv.key();
            if (k.equals(af.titleName()) || k.equals(af.authorName()) || k.equals(af.isbnName())) {
                continue;
            }
            fields.add(new String[] {k, kv.value()});
        }
        fields.add(new String[] {af.titleName(), b.title()});
        fields.add(new String[] {af.authorName(), b.author()});
        fields.add(new String[] {af.isbnName(), b.isbn()});
        return af.isPost() ? Http.formPost(af.action(), fields, af.pageUri()) : Http.formGet(af.action(), fields);
    }

    private static Data.Book submitted;
    private static AssertionError submitFailure;

    /**
     * Adds one book through the UI form once for the whole run (the tests about the form's effect share it) and returns it.
     * The final response must be a 2xx page (a redirect to the list is followed).
     */
    static synchronized Data.Book submittedBook() {
        if (submitFailure != null) {
            throw submitFailure;
        }
        if (submitted != null) {
            return submitted;
        }
        try {
            Http.Resp page = Http.pageGet("/books");
            assertTrue(page.ok2xx(), "GET /books must be 200, got " + page.snippet());
            AddForm af = findAddForm(page);
            assertTrue(af != null, "GET /books has no <form> with title, author and isbn controls; " + describeForms(page));
            Data.Book b = Data.fresh();
            Http.Resp r = submit(af, b);
            assertTrue(r.ok2xx(), "submitting the add form (" + (af.isPost() ? "POST " : "GET ") + af.action() + ") must end on a 2xx page after "
                    + "redirects, got " + r.snippet() + " at " + r.uri());
            submitted = b;
            return b;
        } catch (AssertionError e) {
            submitFailure = e;
            throw e;
        }
    }
}
