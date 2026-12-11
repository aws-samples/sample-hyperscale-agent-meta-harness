package oracle;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import org.junit.jupiter.api.Order;
import org.junit.jupiter.api.Tag;
import org.junit.jupiter.api.Test;

/** ADVISORY (reported, never gating). Static expectations that follow from the prompt only loosely. */
@Tag("advisory")
@Order(120)
class AdvisoryProjectTest {

    /** "the current Spring Boot release": at the time of writing the 4.x line (3.x is no longer current). */
    @Test
    void springBootIsVersion4OrLater() {
        String v = Pom.load().bootVersion();
        assertNotNull(v, "no Spring Boot version found in pom.xml");
        Matcher m = Pattern.compile("^(\\d+)").matcher(v);
        assertTrue(m.find() && Integer.parseInt(m.group(1)) >= 4, "Spring Boot version is " + v);
    }

    /** A REST API and a web UI need a servlet or reactive web starter (spring-boot-starter-web, -webmvc or -webflux). */
    @Test
    void pomHasASpringWebStarter() {
        Pom pom = Pom.load();
        assertTrue(pom.dependencies().stream().anyMatch(d -> d.artifact() != null && d.artifact().matches("spring-boot-starter-web(mvc|flux)?")),
                "no spring-boot-starter-web, -webmvc or -webflux dependency");
    }

    /** "one service `db`": the compose file defines that service and no other. */
    @Test
    void composeHasOnlyTheDbService() {
        assertEquals(List.of("db"), List.copyOf(Project.composeServices().keySet()), "compose services");
    }

    /** "the controllers with MockMvc, the service layer against mocks": the unit tests use MockMvc and Mockito. */
    @Test
    void unitTestsUseMockMvcAndMockito() {
        boolean mockMvc = false;
        boolean mockito = false;
        for (Path p : Project.testFiles(".java")) {
            String s = Env.read(p);
            mockMvc |= s.contains("MockMvc");
            mockito |= s.contains("org.mockito") || s.contains("@Mock") || s.contains("@ExtendWith(MockitoExtension");
        }
        assertTrue(mockMvc, "no test source mentions MockMvc");
        assertTrue(mockito, "no test source uses Mockito");
    }

    /**
     * The scripts copy their reports under test-results/ (the prompt names test-results/unit, test-results/integration and test-results/e2e).
     * Only a text heuristic: a script may build the path from a shared helper, so the shell files of scripts/ together must mention test-results.
     */
    @Test
    void scriptsMentionTheTestResultsDirectory() {
        StringBuilder all = new StringBuilder();
        for (Path p : Env.files(Project.root().resolve("scripts"))) {
            if (p.getFileName().toString().endsWith(".sh")) {
                all.append(Env.read(p)).append('\n');
            }
        }
        assertTrue(all.toString().contains("test-results"), "no shell script below scripts/ mentions test-results");
        for (String tier : List.of("unit", "integration", "e2e")) {
            assertTrue(Files.isRegularFile(Project.root().resolve("scripts/test-" + tier + ".sh")), "scripts/test-" + tier + ".sh does not exist");
        }
    }

    /** The Maven wrapper is complete: the wrapper properties that say which Maven to download exist. */
    @Test
    void mavenWrapperPropertiesExist() {
        assertTrue(Files.isRegularFile(Project.root().resolve(".mvn/wrapper/maven-wrapper.properties")), ".mvn/wrapper/maven-wrapper.properties does not exist");
    }
}
