package oracle;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import javax.xml.XMLConstants;
import javax.xml.parsers.DocumentBuilderFactory;
import javax.xml.xpath.XPath;
import javax.xml.xpath.XPathConstants;
import javax.xml.xpath.XPathExpressionException;
import javax.xml.xpath.XPathFactory;
import org.w3c.dom.Document;
import org.w3c.dom.Element;
import org.w3c.dom.Node;
import org.w3c.dom.NodeList;

/** A read-only view of the delivered pom.xml (parsed with DOCTYPE declarations refused: the file is untrusted data). */
final class Pom {
    record Dep(String group, String artifact, String version, String scope) {}

    private final Document doc;
    private final Map<String, String> props = new LinkedHashMap<>();
    private final XPath xp = XPathFactory.newInstance().newXPath();

    private Pom(Document doc) {
        this.doc = doc;
        NodeList kids = nodes("/project/properties/*");
        for (int i = 0; i < kids.getLength(); i++) {
            props.put(kids.item(i).getNodeName(), kids.item(i).getTextContent().trim());
        }
    }

    static Pom load() {
        Path p = Env.src().resolve("pom.xml");
        if (!Files.isRegularFile(p)) {
            throw new AssertionError("there is no pom.xml at the repository root (" + p + ")");
        }
        try {
            DocumentBuilderFactory f = DocumentBuilderFactory.newInstance();
            f.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
            f.setFeature(XMLConstants.FEATURE_SECURE_PROCESSING, true);
            f.setXIncludeAware(false);
            f.setExpandEntityReferences(false);
            return new Pom(f.newDocumentBuilder().parse(p.toFile()));
        } catch (Exception e) {
            throw new AssertionError("pom.xml cannot be parsed: " + e, e);
        }
    }

    private NodeList nodes(String expr) {
        try {
            return (NodeList) xp.evaluate(expr, doc, XPathConstants.NODESET);
        } catch (XPathExpressionException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String child(Element e, String name) {
        for (Node n = e.getFirstChild(); n != null; n = n.getNextSibling()) {
            if (n.getNodeType() == Node.ELEMENT_NODE && n.getNodeName().equals(name)) {
                return n.getTextContent().trim();
            }
        }
        return null;
    }

    private List<Dep> deps(String expr) {
        List<Dep> out = new ArrayList<>();
        NodeList l = nodes(expr);
        for (int i = 0; i < l.getLength(); i++) {
            Element e = (Element) l.item(i);
            out.add(new Dep(child(e, "groupId"), child(e, "artifactId"), child(e, "version"), child(e, "scope")));
        }
        return out;
    }

    /** Dependencies of the project itself (also those in profiles), not those of plugins or dependencyManagement. */
    List<Dep> dependencies() {
        List<Dep> out = deps("/project/dependencies/dependency");
        out.addAll(deps("/project/profiles/profile/dependencies/dependency"));
        return out;
    }

    List<Dep> managed() {
        return deps("/project/dependencyManagement/dependencies/dependency");
    }

    /** The parent's artifact and version, or null. */
    Dep parent() {
        List<Dep> l = deps("/project/parent");
        return l.isEmpty() ? null : l.get(0);
    }

    String resolve(String v) {
        String cur = v;
        for (int i = 0; i < 6 && cur != null && cur.contains("${"); i++) {
            String before = cur;
            for (Map.Entry<String, String> e : props.entrySet()) {
                cur = cur.replace("${" + e.getKey() + "}", e.getValue());
            }
            if (cur.equals(before)) {
                break;
            }
        }
        return cur;
    }

    /** Values that declare the Java level: properties, and the compiler plugin's release, source and target (placeholders resolved). */
    Set<String> javaLevels() {
        Set<String> out = new LinkedHashSet<>();
        for (String k : List.of("java.version", "maven.compiler.release", "maven.compiler.source", "maven.compiler.target")) {
            if (props.containsKey(k)) {
                out.add(resolve(props.get(k)));
            }
        }
        NodeList l = nodes("//plugin[artifactId='maven-compiler-plugin']//configuration/*[self::release or self::source or self::target]");
        for (int i = 0; i < l.getLength(); i++) {
            out.add(resolve(l.item(i).getTextContent().trim()));
        }
        return out;
    }

    /** The Spring Boot version: the starter parent's, else the BOM import's, else the spring-boot.version property. */
    String bootVersion() {
        Dep p = parent();
        if (p != null && "org.springframework.boot".equals(p.group())) {
            return resolve(p.version());
        }
        for (Dep d : managed()) {
            if ("spring-boot-dependencies".equals(d.artifact())) {
                return resolve(d.version());
            }
        }
        return props.containsKey("spring-boot.version") ? resolve(props.get("spring-boot.version")) : null;
    }

    /** True when the plugin is in the build's plugins (so it takes part in the build; pluginManagement alone does not count). */
    boolean hasBuildPlugin(String artifactId) {
        return nodes("/project/build/plugins/plugin[artifactId='" + artifactId + "']").getLength() > 0
                || nodes("/project/profiles/profile/build/plugins/plugin[artifactId='" + artifactId + "']").getLength() > 0;
    }

    static String readText(Path p) throws IOException {
        return Files.readString(p);
    }
}
