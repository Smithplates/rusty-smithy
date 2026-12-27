"""Exercise the correctness gates without downloading tools or launching a JVM."""

import json
import sys
import tempfile
import unittest
from hashlib import sha256
from pathlib import Path
from unittest.mock import patch

import native_image
from smoke import compare, invoke, jvm_identity, run_case, runtimes
from workloads import (
    CLIENT,
    NATIVE_PLUGIN_HOST,
    artifacts,
    commands,
    config,
    digest,
    verify,
    verify_document,
)


class WorkloadTests(unittest.TestCase):
    def setUp(self):
        self.jvms = {
            "smithy-jvm": "/openjdk/java",
            "smithy-graalvm-jvm": "/graalvm/java",
        }
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.output = self.root / "out"
        self.model = self.output / "source/model/model.json"
        self.model.parent.mkdir(parents=True)

    def test_skipped_plugin_cannot_reuse_previous_build(self):
        self.model.write_text('{"smithy":"2.0","shapes":{}}')
        with (
            patch("smoke.WORK", self.root),
            self.assertRaisesRegex(ValueError, "No output"),
        ):
            invoke([sys.executable, "-c", "pass"], {}, {}, "model", None)

    def test_same_java_under_two_names_is_rejected(self):
        java = self.root / "bin/java"
        java.parent.mkdir()
        java.symlink_to(sys.executable)
        with (
            patch.dict("os.environ", {}, clear=True),
            patch("smoke.shutil.which", return_value=sys.executable),
            self.assertRaisesRegex(ValueError, "distinct JVMs"),
        ):
            runtimes(self.root)

    def test_graalvm_brand_alone_does_not_prove_graal_jit(self):
        java = self.root / "java"
        java.write_bytes(b"launcher")
        with patch("smoke.subprocess.run") as probe:
            probe.return_value.stderr = (
                "Property settings:\n    java.vendor = Oracle Corporation\n"
                'java version "25"\nOracle GraalVM 25\n'
            )
            probe.return_value.stdout = (
                "bool UseCompiler = true\nbool UseJVMCICompiler = true\n"
                "intx TieredStopAtLevel = 4\n"
            )
            self.assertEqual(
                jvm_identity(java, graal=True),
                {
                    "vendor": "Oracle Corporation",
                    "version": 'java version "25" Oracle GraalVM 25',
                    "flags": {
                        "UseCompiler": "true",
                        "UseJVMCICompiler": "true",
                        "TieredStopAtLevel": "4",
                    },
                    "launcher_sha256": sha256(b"launcher").hexdigest(),
                },
            )
            probe.return_value.stdout = probe.return_value.stdout.replace(
                "UseJVMCICompiler = true", "UseJVMCICompiler = false"
            )
            with self.assertRaisesRegex(ValueError, "Graal JIT"):
                jvm_identity(java, graal=True)

    def test_graalvm_jvm_differs_only_by_launcher(self):
        hosts = commands(
            CLIENT, {"plugin": "provider.jar"}, "rust", "native", self.jvms
        )
        graal = hosts["smithy-graalvm-jvm"]
        self.assertEqual(graal[0], "/graalvm/java")
        self.assertEqual(graal[1:], hosts["smithy-jvm"][1:])
        self.assertEqual(hosts["smithy-jvm"][0], "/openjdk/java")

    def test_native_image_mismatch_stops_before_sampling(self):
        hosts = commands(
            "model", {"smithy-aws-traits": "traits.jar"}, "rust", "native", self.jvms
        )
        with patch("smoke.invoke") as run:
            run.side_effect = [
                ({"model.json": b"one"}, {}),
                ({"model.json": b"one"}, {}),
                ({"model.json": b"two"}, {}),
            ]
            with self.assertRaisesRegex(ValueError, "Artifact mismatch"):
                run_case(
                    "model",
                    {},
                    {"smithy-aws-traits": "traits.jar"},
                    hosts,
                    None,
                    digest({"model.json": b"one"}),
                )
            self.assertEqual(run.call_count, 3)

    def test_native_adapter_rejects_missing_or_stale_recipe(self):
        image = self.root / "smithplates-run"
        image.write_bytes(b"executable")
        image.chmod(0o500)
        manifest_path = image.with_suffix(".json")
        manifest = {
            "jars_sha256": native_image.checksum(native_image.LOCK),
            "smithplates_sha256": native_image.checksum(native_image.SMITHPLATES_LOCK),
            "source_sha256": native_image.checksum(native_image.RUN_SOURCE),
            "image_sha256": native_image.checksum(image),
        }
        with patch.object(native_image, "RUN_IMAGE", image):
            for recipe_fields in ({}, {"recipe_sha256": "0" * 64}):
                with self.subTest(recipe_fields=recipe_fields):
                    manifest_path.write_text(json.dumps({**manifest, **recipe_fields}))
                    with self.assertRaisesRegex(ValueError, "recipe"):
                        native_image.identity(image)

    def test_native_adapter_attests_the_compiled_source_snapshot(self):
        source = self.root / "SmithplatesRun.java"
        original = b"class SmithplatesRun {}"
        source.write_bytes(original)
        image = self.root / "smithplates-run"

        def compile_image(command, **kwargs):
            if command[0].name == "javac":
                source.write_bytes(b"class SmithplatesRun { int changed; }")
                self.assertEqual(command[-1].name, source.name)
                self.assertEqual(command[-1].read_bytes(), original)
            else:
                command[command.index("-o") + 1].write_bytes(b"executable")

        with (
            patch.multiple(
                native_image,
                RUN_IMAGE=image,
                RUN_SOURCE=source,
                WORK=self.root,
            ),
            patch.object(
                sys, "argv", ["build", "--graal-home", ".", "--smithplates-run"]
            ),
            patch("native_image.jars", return_value={}),
            patch("native_image.smithplates_jars", return_value={}),
            patch("native_image.trace"),
            patch("native_image.run_generator"),
            patch("native_image.subprocess.check_output", return_value="GraalVM"),
            patch("native_image.subprocess.run", side_effect=compile_image),
        ):
            native_image.main()
            manifest = json.loads(image.with_suffix(".json").read_text())
            self.assertEqual(manifest["source_sha256"], sha256(original).hexdigest())
            with self.assertRaisesRegex(ValueError, "Smithplates adapter changed"):
                native_image.identity(image)

    def test_shared_missing_python_module_stops_before_sampling(self):
        paths = {"smithy-aws-traits": "traits.jar", "smithplates-http-ir": "http.jar"}
        hosts = commands("smithplates-python", paths, "rust", "native", self.jvms)
        files = self.python_client()
        bindings = "src/generated/smithplates/codegen/http/bindings.py"
        expected = digest({**files, bindings: b"class Binding: pass"})
        with patch("smoke.invoke", return_value=(files, {})) as run:
            with self.assertRaisesRegex(ValueError, "differs from outputs.json"):
                run_case("smithplates-python", {}, paths, hosts, None, expected)
            self.assertEqual(run.call_count, len(hosts))

    def test_linked_providers_run_without_java_classpath(self):
        hosts = commands(
            CLIENT, {"plugin": "provider.jar"}, "rust", "native", self.jvms, "classes"
        )
        native = hosts["smithy-graalvm-native"]
        self.assertEqual(native[0], "native")
        self.assertNotIn("provider.jar", native)
        self.assertIn("provider.jar", hosts["smithy-jvm"])
        self.assertIn("--bridge-classes", hosts["rusty-smithy"])
        self.assertNotIn("classes", native)

    def test_rust_native_plugin_keeps_settings_and_checks_stdin_before_timing(self):
        case = "smithplates-python"
        paths = {"smithy-aws-traits": "traits.jar", "smithplates-http-ir": "http.jar"}
        hosts = commands(
            case, paths, "rust", "native", self.jvms, "classes", native_plugin=True
        )
        cmd = hosts[NATIVE_PLUGIN_HOST]
        self.assertNotIn("--classpath", cmd)
        self.assertNotIn("--bridge-classes", cmd)
        self.assertIn("--bridge-classes", hosts["rusty-smithy"])
        settings = config(case, paths)
        files = self.python_client()
        stages = []

        def generate(command, cwd, parent, *, env):
            self.assertEqual(command, cmd)
            self.assertNotIn("JAVA_HOME", env)
            self.assertFalse(Path(env["PATH"]).exists())
            build = json.loads((cwd / "smithy-build.json").read_text())
            run = build["plugins"][f"run::{case}"]
            executable, arg, *flags = run["command"]
            self.assertEqual(executable, "/bin/smithplates-run")
            self.assertEqual(
                json.loads((cwd / arg).read_text()),
                settings["plugins"][f"smithplates::{case}"],
            )
            stages.append(flags)
            root = cwd / "out/source" / case
            for name, data in files.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(data)
            if flags:
                (root / "stdin.json").write_text('{"shapes":{}}')
            return 1, 2

        with (
            patch("smoke.WORK", self.root),
            patch("smoke.RUN_IMAGE", Path("/bin/smithplates-run")),
            patch("smoke.measure", side_effect=generate),
        ):
            args = (
                case,
                {"catalog.smithy": b""},
                paths,
                {NATIVE_PLUGIN_HOST: cmd},
                None,
                digest(files),
            )
            with self.assertRaisesRegex(ValueError, "stdin differs"):
                run_case(*args, model_digest=digest({"model.json": b"{}"}))
            run_case(*args, model_digest=digest({"model.json": b'{"shapes":{}}'}))
        self.assertEqual(stages, [["--capture"], ["--capture"], []])

    def test_empty_artifact(self):
        self.model.touch()
        with self.assertRaisesRegex(ValueError, "empty artifact"):
            artifacts(self.output, "model")

    def python_client(self, method=b'"GET",', path=b"/items/"):
        base = "src/generated/benchmark/example"
        return {
            f"{base}/catalog/client/items_client.py": (
                b"class Client:\n    async def get_item(self, id_) -> GetItemOutput:\n"
                b"        _encoded_id_ = _encode_path_label(id_)\n"
                b'        request_url = f"{self._base_url}'
                + path
                + b'{_encoded_id_}"\n'
                b"        response = await self._client.request(\n"
                b"            " + method + b"\n            request_url,\n        )\n"
            ),
            f"{base}/get_item_output.py": (
                b"\nclass GetItemOutput(BaseModel):\n"
                b"    name: str = Field(...)\n"
                b"    note: str | None = Field(default=None)\n"
            ),
        }

    def test_matching_clients_cannot_skip_a_route(self):
        with self.assertRaisesRegex(ValueError, "binding for GetItem"):
            verify(
                "smithplates-python", self.python_client(path=b"/wrong/"), self.root, 1
            )

    def test_get_in_comment_does_not_validate_post(self):
        files = self.python_client(method=b'"POST",  # "GET"')
        with self.assertRaisesRegex(ValueError, "binding for GetItem"):
            verify("smithplates-python", files, self.root, 1)

    def test_comment_cannot_replace_required_response_field(self):
        files = self.python_client()
        output = "src/generated/benchmark/example/get_item_output.py"
        files[output] = files[output].replace(
            b"name: str = Field(...)",
            b"name: str | None = None  # name: str = Field(...)",
        )
        with self.assertRaisesRegex(ValueError, "response: GetItemOutput"):
            verify("smithplates-python", files, self.root, 1)

    def test_measured_tree_includes_all_smithplates_modules(self):
        client = self.output / "source/smithplates-rust/src/generated/catalog"
        client.mkdir(parents=True)
        (client / "client.rs").write_text("pub struct Client;")
        models = client / "models.rs"
        models.write_text("pub struct Item;")
        reference = artifacts(self.output, "smithplates-rust")
        models.unlink()
        with self.assertRaisesRegex(ValueError, "models.rs"):
            compare(reference, artifacts(self.output, "smithplates-rust"))

    def test_unexpected_file(self):
        self.model.write_text("{}")
        self.model.with_suffix(".txt").write_text("extra")
        with self.assertRaisesRegex(ValueError, "Expected only"):
            artifacts(self.output, "model")

    def test_input_cannot_stand_in_for_output(self):
        self.model.symlink_to(__file__)
        with self.assertRaisesRegex(ValueError, "Symlink"):
            artifacts(self.output, "model")

    def test_ignore_json_layout_but_preserve_list_order(self):
        self.model.write_text('{"smithy":"2.0","metadata":{"items":[1,2]}}')
        expected = artifacts(self.output, "model")
        self.model.write_text('{"metadata": {"items": [1, 2]}, "smithy": "2.0"}')
        compare(expected, artifacts(self.output, "model"))
        self.model.write_text('{"metadata": {"items": [2, 1]}, "smithy": "2.0"}')
        with self.assertRaisesRegex(ValueError, "model.json"):
            compare(expected, artifacts(self.output, "model"))

    def test_model_requires_exact_operation_references(self):
        service = {
            "type": "service",
            "operations": [{"target": "benchmark.example#GetItem"}] * 2,
            "traits": {"aws.protocols#restJson1": {}},
        }
        model = {"shapes": {"benchmark.example#Catalog": service}}
        with self.assertRaisesRegex(ValueError, "operation count/references"):
            verify_document("model", model, 2)
        service["operations"][0] = {"target": "benchmark.example#GetItem001"}
        with self.assertRaisesRegex(ValueError, "Incorrect model operation"):
            verify_document("model", model, 2)

    def catalog_model(self):
        namespace = "benchmark.example#"
        shapes = {
            f"{namespace}Catalog": {
                "type": "service",
                "operations": [],
                "traits": {"aws.protocols#restJson1": {}},
            }
        }
        for suffix in ("", "001"):
            shape_id = f"{namespace}GetItem{suffix}"
            shapes[f"{namespace}Catalog"]["operations"].append({"target": shape_id})
            shapes[shape_id] = {
                "type": "operation",
                "traits": {
                    "smithy.api#http": {
                        "method": "GET",
                        "uri": f"/items{suffix}/{{id}}",
                        "code": 200,
                    }
                },
                "input": {"target": f"{shape_id}Input"},
                "output": {"target": f"{shape_id}Output"},
            }
            shapes[f"{shape_id}Input"] = {
                "type": "structure",
                "members": {
                    "id": {
                        "target": "smithy.api#String",
                        "traits": {
                            "smithy.api#httpLabel": {},
                            "smithy.api#required": {},
                        },
                    }
                },
            }
            shapes[f"{shape_id}Output"] = {
                "type": "structure",
                "members": {
                    "name": {
                        "target": "smithy.api#String",
                        "traits": {"smithy.api#required": {}},
                    },
                    "note": {"target": "smithy.api#String"},
                },
            }
        return {"shapes": shapes}

    def test_model_requires_response_members_on_every_operation(self):
        model = self.catalog_model()
        del model["shapes"]["benchmark.example#GetItem001Output"]["members"]["name"]
        with self.assertRaisesRegex(ValueError, "model response: .*GetItem001Output"):
            verify_document("model", model, 2)

    def test_model_requires_string_input_labels_on_every_operation(self):
        model = self.catalog_model()
        verify_document("model", model, 2)
        member = model["shapes"]["benchmark.example#GetItem001Input"]["members"]["id"]
        for trait in ("smithy.api#httpLabel", "smithy.api#required"):
            with self.subTest(missing_trait=trait):
                del member["traits"][trait]
                with self.assertRaisesRegex(
                    ValueError, r"label: .*GetItem001Input\.id"
                ):
                    verify_document("model", model, 2)
                member["traits"][trait] = {}
        member["target"] = "smithy.api#Integer"
        with self.assertRaisesRegex(ValueError, r"label: .*GetItem001Input\.id"):
            verify_document("model", model, 2)

    def catalog_openapi(self):
        paths = {}
        schemas = {}
        for suffix in ("001", ""):
            name = f"GetItem{suffix}"
            schema_name = f"{name}ResponseContent"
            schema_ref = {"$ref": f"#/components/schemas/{schema_name}"}
            paths[f"/items{suffix}/{{id}}"] = {
                "get": {
                    "operationId": name,
                    "parameters": [
                        {
                            "name": "id",
                            "in": "path",
                            "required": True,
                            "schema": {"type": "string"},
                        }
                    ],
                    "responses": {
                        "200": {"content": {"application/json": {"schema": schema_ref}}}
                    },
                }
            }
            schemas[schema_name] = {
                "type": "object",
                "required": ["name"],
                "properties": {"name": {"type": "string"}, "note": {"type": "string"}},
            }
        return {"paths": paths, "components": {"schemas": schemas}}

    def test_openapi_requires_get_on_every_route(self):
        document = self.catalog_openapi()
        verify_document("openapi", document, 2)
        route = document["paths"]["/items001/{id}"]
        route.clear()
        with self.assertRaisesRegex(ValueError, "OpenAPI operation: /items001"):
            verify_document("openapi", document, 2)

    def test_openapi_requires_string_path_parameters_on_every_route(self):
        document = self.catalog_openapi()
        operation = document["paths"]["/items001/{id}"]["get"]
        parameters = operation.pop("parameters")
        with self.assertRaisesRegex(ValueError, "OpenAPI path parameter: /items001"):
            verify_document("openapi", document, 2)
        parameter = parameters[0]
        for key, value in (
            ("name", "other"),
            ("in", "query"),
            ("required", False),
            ("schema", {"type": "integer"}),
        ):
            with self.subTest(key=key):
                operation["parameters"] = [{**parameter, key: value}]
                with self.assertRaisesRegex(
                    ValueError, "OpenAPI path parameter: /items001"
                ):
                    verify_document("openapi", document, 2)

    def test_openapi_checks_clone_operation_id_and_response_schema(self):
        document = self.catalog_openapi()
        operation = document["paths"]["/items001/{id}"]["get"]
        operation["operationId"] = "GetItem"
        with self.assertRaisesRegex(ValueError, "OpenAPI operation: /items001"):
            verify_document("openapi", document, 2)
        operation["operationId"] = "GetItem001"
        content = operation["responses"]["200"]["content"]
        response = content["application/json"]["schema"]
        response["$ref"] = "#/components/schemas/GetItemResponseContent"
        with self.assertRaisesRegex(ValueError, "OpenAPI response schema: /items001"):
            verify_document("openapi", document, 2)

    def test_duplicate_keys_cannot_hide_conflicts(self):
        self.model.write_text('{"shapes":{"a#Shape":{},"a#Shape":{"type":"string"}}}')
        with self.assertRaisesRegex(ValueError, "Duplicate JSON key: a#Shape"):
            artifacts(self.output, "model")

    def test_generator_must_receive_the_verified_model(self):
        output = self.output / "source/types"
        output.mkdir()
        (output / "types.rs").write_text("pub struct Item;")
        (output / "stdin.json").write_text('{"shapes":{}}')
        expected = digest(
            {"model.json": b'{"shapes":{"example#Api":{"type":"service"}}}'}
        )
        with self.assertRaisesRegex(ValueError, "stdin differs"):
            artifacts(self.output, "types", expected)

    def test_measured_code_must_match_verified_code(self):
        code = (
            "from pathlib import Path; p = Path('out/source/types'); "
            "p.mkdir(parents=True); (p / 'types.rs').write_text('pub struct Wrong;')"
        )
        with (
            patch("smoke.WORK", self.root),
            self.assertRaisesRegex(ValueError, "types.rs"),
        ):
            invoke(
                [sys.executable, "-c", code],
                {},
                {},
                "types",
                None,
                {"types.rs": b"pub struct Expected;"},
            )


if __name__ == "__main__":
    unittest.main()
