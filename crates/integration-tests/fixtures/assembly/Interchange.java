import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.regex.Pattern;
import software.amazon.smithy.model.Model;
import software.amazon.smithy.model.node.Node;
import software.amazon.smithy.model.shapes.ModelSerializer;
import software.amazon.smithy.model.shapes.SmithyIdlComponentOrder;
import software.amazon.smithy.model.shapes.SmithyIdlModelSerializer;
import software.amazon.smithy.model.validation.Severity;

class Interchange {
    public static void main(String[] args) throws Exception {
        if (args.length < 2) throw new IllegalArgumentException("Expected output directory and input files");
        var output = Path.of(args[0]);
        var assembler = Model.assembler();
        for (int i = 1; i < args.length; i++) {
            assembler.addUnparsedModel(args[i], Files.readString(Path.of(args[i])));
        }
        var result = assembler.assemble();
        if (result.isBroken()) {
            var errors = result.getValidationEvents().stream()
                .filter(event -> event.getSeverity().compareTo(Severity.ERROR) >= 0).toList();
            if (errors.size() != 1 || args.length != 2
                    || !Path.of(args[1]).getFileName().toString().equals("conflict.smithy")) {
                throw new IllegalArgumentException(result.getValidationEvents().toString());
            }
            var event = errors.get(0);
            var pattern = Pattern.compile("Metadata conflict for key `([^`\\s]+)`\\. Defined in both `"
                + Pattern.quote(args[1]) + " \\[(\\d+), (\\d+)\\]` and `"
                + Pattern.quote(args[1]) + " \\[(\\d+), (\\d+)\\]`");
            var match = pattern.matcher(event.getMessage());
            if (!event.getId().equals("Model") || !match.matches()
                    || !event.getSourceLocation().toString().equals(args[1] + " [" + match.group(2) + ", " + match.group(3) + "]")) {
                throw new IllegalArgumentException(result.getValidationEvents().toString());
            }
            makeDirectory(output);
            write(output.resolve("diagnostic.txt"), "ERROR metadata-conflict " + match.group(1)
                + " " + Path.of(args[1]).getFileName() + " " + match.group(4) + ":" + match.group(5)
                + " " + match.group(2) + ":" + match.group(3) + "\n");
            return;
        }
        var model = result.unwrap();
        var idl = SmithyIdlModelSerializer.builder().componentOrder(SmithyIdlComponentOrder.ALPHA_NUMERIC)
            .build().serialize(model);
        for (var path : idl.keySet()) {
            if (path.isAbsolute() || path.getNameCount() != 1 || !path.toString().endsWith(".smithy")
                    || path.toString().equals("..")) {
                throw new IllegalArgumentException("Unsafe output path: " + path);
            }
        }
        makeDirectory(output);
        var idlDir = output.resolve("idl");
        makeDirectory(idlDir);
        write(output.resolve("model.json"), Node.printJson(ModelSerializer.builder().build().serialize(model)));
        for (var entry : idl.entrySet()) {
            write(idlDir.resolve(entry.getKey()), entry.getValue());
        }
    }

    private static void makeDirectory(Path path) throws Exception {
        Files.createDirectories(path);
        if (!Files.isDirectory(path, LinkOption.NOFOLLOW_LINKS)) {
            throw new IllegalArgumentException("Not a directory: " + path);
        }
    }

    private static void write(Path path, String value) throws Exception {
        Files.writeString(path, value, StandardOpenOption.CREATE_NEW);
    }
}
