import java.nio.charset.StandardCharsets;
import java.util.LinkedHashSet;
import software.amazon.smithy.build.model.MavenConfig;
import software.amazon.smithy.build.model.MavenRepository;
import software.amazon.smithy.cli.dependencies.MavenDependencyResolver;
import software.amazon.smithy.model.node.ArrayNode;
import software.amazon.smithy.model.node.Node;

class Resolve {
    public static void main(String[] args) throws Exception {
        var response = System.out;
        System.setOut(System.err);
        var config = MavenConfig.fromNode(Node.parse(new String(System.in.readAllBytes(), StandardCharsets.UTF_8)));
        var resolver = new MavenDependencyResolver(System.getenv("SMITHY_MAVEN_CACHE"));
        var repositories = new LinkedHashSet<MavenRepository>();
        var urls = System.getenv("SMITHY_MAVEN_REPOS");
        if (urls != null) {
            for (String url : urls.split("\\|")) {
                repositories.add(MavenRepository.builder().url(url.trim()).build());
            }
        }
        repositories.addAll(config.getRepositories());
        if (urls == null && repositories.isEmpty()) {
            repositories.add(MavenRepository.builder().url("https://repo.maven.apache.org/maven2").build());
        }
        repositories.forEach(resolver::addRepository);
        config.getDependencies().forEach(resolver::addDependency);
        var paths = ArrayNode.builder();
        for (var artifact : resolver.resolve()) {
            paths.withValue(artifact.getPath().toAbsolutePath().toString());
        }
        response.write(Node.printJson(paths.build()).getBytes(StandardCharsets.UTF_8));
        response.flush();
    }
}
