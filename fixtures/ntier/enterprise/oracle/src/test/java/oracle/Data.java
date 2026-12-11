package oracle;

import java.util.UUID;
import java.util.concurrent.ThreadLocalRandom;

/** Unique test data. The ISBN is a valid ISBN-13 so that a validating application accepts it too. */
final class Data {
    private Data() {}

    record Book(String title, String author, String isbn) {}

    static String uuid() {
        return UUID.randomUUID().toString();
    }

    static Book fresh() {
        return new Book("Oracle Title " + uuid(), "Oracle Author " + uuid().substring(0, 8), isbn13());
    }

    static Book withTitle(String title) {
        return new Book(title, "Oracle Author " + uuid().substring(0, 8), isbn13());
    }

    /** A random ISBN-13 (978 prefix, nine random digits, the correct check digit), digits only. */
    static String isbn13() {
        StringBuilder sb = new StringBuilder("978");
        for (int i = 0; i < 9; i++) {
            sb.append(ThreadLocalRandom.current().nextInt(10));
        }
        int sum = 0;
        for (int i = 0; i < 12; i++) {
            int d = sb.charAt(i) - '0';
            sum += (i % 2 == 0) ? d : 3 * d;
        }
        sb.append((10 - sum % 10) % 10);
        return sb.toString();
    }
}
