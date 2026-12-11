package oracle;

import java.io.IOException;
import java.net.CookieManager;
import java.net.CookiePolicy;
import java.net.ProxySelector;
import java.net.URI;
import java.net.URLEncoder;
import java.net.http.HttpClient;
import java.net.http.HttpHeaders;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.List;

/**
 * HTTP against the running application. Two clients: API (never follows redirects, so a 3xx from the REST API is seen as it is)
 * and BROWSER (follows redirects and keeps cookies, as a person's browser does). Neither uses a proxy: the application is on 127.0.0.1.
 */
final class Http {
    private Http() {}

    static {
        System.setProperty("jdk.httpclient.keepalive.timeout", "3");
    }

    record Resp(int status, String body, HttpHeaders headers, URI uri) {
        String contentType() {
            return headers.firstValue("content-type").orElse("");
        }

        String header(String name) {
            return headers.firstValue(name).orElse(null);
        }

        boolean ok2xx() {
            return status >= 200 && status < 300;
        }

        /** Status and the start of the body on one line, for assertion messages. */
        String snippet() {
            String b = body == null ? "" : body.replaceAll("\\s+", " ");
            return "HTTP " + status + " " + (contentType().isEmpty() ? "" : "[" + contentType() + "] ")
                    + (b.length() > 300 ? b.substring(0, 300) + "..." : b);
        }
    }

    static final HttpClient API = HttpClient.newBuilder()
            .version(HttpClient.Version.HTTP_1_1)
            .proxy(ProxySelector.of(null))
            .followRedirects(HttpClient.Redirect.NEVER)
            .connectTimeout(Duration.ofSeconds(10))
            .build();

    static final HttpClient BROWSER = HttpClient.newBuilder()
            .version(HttpClient.Version.HTTP_1_1)
            .proxy(ProxySelector.of(null))
            .followRedirects(HttpClient.Redirect.NORMAL)
            .cookieHandler(new CookieManager(null, CookiePolicy.ACCEPT_ALL))
            .connectTimeout(Duration.ofSeconds(10))
            .build();

    static Resp send(HttpClient client, HttpRequest request) {
        try {
            HttpResponse<String> r = client.send(request, HttpResponse.BodyHandlers.ofString());
            return new Resp(r.statusCode(), r.body(), r.headers(), r.uri());
        } catch (IOException e) {
            throw new AssertionError(request.method() + " " + request.uri() + " failed: " + e + appLogHint(), e);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new AssertionError(request.method() + " " + request.uri() + " interrupted", e);
        }
    }

    private static String appLogHint() {
        return App.logFile() == null ? "" : "\napplication log tail:\n" + Env.tail(App.logFile(), 25);
    }

    private static HttpRequest.Builder req(String url, Duration timeout) {
        return HttpRequest.newBuilder(URI.create(url)).timeout(timeout);
    }

    /** GET on the REST API (JSON) of the shared application. */
    static Resp apiGet(String path) {
        return apiGetAt(App.base(), path);
    }

    static Resp apiGetAt(String base, String path) {
        return send(API, req(base + path, Duration.ofSeconds(60)).header("Accept", "application/json").GET().build());
    }

    static Resp apiPostJson(String path, String json) {
        return apiPostJsonAt(App.base(), path, json);
    }

    static Resp apiPostJsonAt(String base, String path, String json) {
        return send(API, req(base + path, Duration.ofSeconds(60))
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(json, StandardCharsets.UTF_8))
                .build());
    }

    /** GET as a browser (HTML, redirects followed, cookies kept). `target` is a path or an absolute URL. */
    static Resp pageGet(String target, Duration timeout) {
        String url = target.startsWith("http") ? target : App.base() + target;
        return send(BROWSER, req(url, timeout).header("Accept", "text/html,application/xhtml+xml").GET().build());
    }

    static Resp pageGet(String target) {
        return pageGet(target, Duration.ofSeconds(60));
    }

    /** Submits form fields as a browser does: POST application/x-www-form-urlencoded, redirects followed. */
    static Resp formPost(URI action, List<String[]> fields, URI referer) {
        return send(BROWSER, req(action.toString(), Duration.ofSeconds(60))
                .header("Accept", "text/html,application/xhtml+xml")
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("Referer", referer.toString())
                .POST(HttpRequest.BodyPublishers.ofString(encode(fields), StandardCharsets.UTF_8))
                .build());
    }

    static Resp formGet(URI action, List<String[]> fields) {
        String base = action.toString();
        int q = base.indexOf('?');
        if (q >= 0) {
            base = base.substring(0, q);
        }
        return send(BROWSER, req(base + "?" + encode(fields), Duration.ofSeconds(60))
                .header("Accept", "text/html,application/xhtml+xml").GET().build());
    }

    static String encode(List<String[]> fields) {
        StringBuilder sb = new StringBuilder();
        for (String[] f : fields) {
            if (sb.length() > 0) {
                sb.append('&');
            }
            sb.append(URLEncoder.encode(f[0], StandardCharsets.UTF_8)).append('=')
                    .append(URLEncoder.encode(f[1] == null ? "" : f[1], StandardCharsets.UTF_8));
        }
        return sb.toString();
    }
}
