use std::collections::BTreeMap;

use rusty_smithy_ast::{OperationIo, OperationPropertyKind as Property, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, ResolvedOperation, ResolvedShape, assemble,
    assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace ns\n";

#[test]
fn preserves_order_spans_and_inline_syntax() {
    let source = format!(
        "{HEADER}operation O {{\r\n errors: [Z, // é\r\n a#B Z]\r\n output : a#Reply input := @sensitive {{ a: String }}}}"
    );
    let document = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &document.statements.last().unwrap().kind else {
        panic!()
    };
    let ShapeKind::Operation { properties, .. } = &shape.kind else {
        panic!()
    };
    let [errors, output, input] = properties.as_slice() else {
        panic!()
    };
    let Property::Errors(ids) = &errors.kind else {
        panic!()
    };
    assert_eq!(
        ids.iter()
            .map(|id| &source[id.span.clone()])
            .collect::<Vec<_>>(),
        ["Z", "a#B", "Z"]
    );
    assert!(
        matches!(&output.kind, Property::Output(OperationIo::Named(id)) if id.value == "a#Reply")
    );
    assert_eq!(&source[output.span.clone()], "output : a#Reply");
    let Property::Input(OperationIo::Inline(inline)) = &input.kind else {
        panic!()
    };
    assert_eq!(
        &source[input.span.clone()],
        "input := @sensitive { a: String }"
    );
    assert_eq!(&source[inline.name.span.clone()], "input");
    assert_eq!(inline.name.value, "OInput");
    assert_eq!(inline.annotations.traits.len(), 1);
    assert!(
        matches!(&inline.kind, ShapeKind::Structure {members, ..} if members[0].name.value == "a")
    );
}

#[test_case("input: A input := {}", "input", "duplicate operation property"; "duplicate input")]
#[test_case("output := {} output: B", "output", "duplicate operation property"; "duplicate output")]
#[test_case("errors: [] errors: []", "errors", "duplicate operation property"; "duplicate errors")]
#[test_case("error: []", "error", "unknown operation property"; "unknown property")]
#[test_case("input := String", "String", "expected opening brace"; "inline scalar")]
#[test_case("input := { 1. code: String }", "1", "member indexes require Smithy 2.1"; "inline index gate")]
#[test_case(r#"output := { @pattern(#re "abc") code: String }"#, "#", "tagged string literals require Smithy 2.1"; "inline tag gate")]
#[test_case("output : = {}", "=", "expected operation target"; "split walrus")]
#[test_case("errors := {}", "=", "expected [ before operation errors"; "inline errors")]
#[test_case("errors: [A$b]", "$", "expected a root shape ID"; "member error")]
#[test_case("output: ns#A$b", "$", "expected a root shape ID"; "member output")]
#[test_case("input := { a: A a: B }", "a", "duplicate member name"; "duplicate inline member")]
#[test_case("input : {}", "{", "expected operation target"; "missing walrus")]
fn rejects_property(body: &str, token: &str, message: &str) {
    let source = format!("{HEADER}operation O {{ {body} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    let start = source.rfind(token).unwrap();
    assert_eq!(error.span, start..start + token.len());
}

#[test_case("input: String", "", "input", "String"; "scalar input")]
#[test_case("input: Values", "list Values { member: String }", "input", "Values"; "list input")]
#[test_case("output: Choice", "enum Choice { A }", "output", "Choice"; "enum output")]
#[test_case("errors: [Failure]", "union Failure { reason: String }", "errors", "Failure"; "union error")]
#[test_case("output: O", "", "output", "O"; "operation output")]
#[test_case("errors: [E]", "structure E {}", "errors", "E"; "missing error marker")]
#[test_case("errors: [Unit]", "", "errors", "Unit"; "unit error")]
#[test_case("input: E", "@error(\"client\") structure E {}", "input", "E"; "error input")]
#[test_case("output: I", "structure I {}\napply I @input", "output", "I"; "late input marker")]
#[test_case("input := @output {}", "", "input", "input"; "opposite inline marker")]
#[test_case("input: T", "@trait structure T {}", "input", "T"; "trait definition")]
#[test_case("input: T", "@mixin structure T {}", "input", "T"; "named mixin input")]
#[test_case("output: T", "structure T {}\napply T @mixin", "output", "T"; "applied mixin output")]
#[test_case("errors: [T]", "@mixin @error(\"client\") structure T {}", "errors", "T"; "mixin error")]
#[test_case("input := @mixin {}", "", "input", "input"; "inline mixin input")]
fn invalid_relationship(body: &str, extra: &str, role: &str, token: &str) {
    let source = format!("{HEADER}operation O {{ {body} }}\n{extra}");
    let document = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &document)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidOperationTarget {property, ..} if *property == role)
    );
    assert_eq!(&source[finding.primary.span.clone()], token);
}

#[test_case("input"; "request")]
#[test_case("output"; "response")]
fn validates_generated_structure_members(role: &str) {
    let source = format!("{HEADER}operation O {{ {role} := {{ bad: Unit }} }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnitTarget(_)
    ));
    assert_eq!(&source[report.diagnostics[0].primary.span.clone()], "Unit");
}

#[test_case("input", "OInput", "{ field: String }", "api"; "request")]
#[test_case("output", "OOutput", "{ field: String }", "api"; "response")]
#[test_case("output", "OOutput", "with [Base] {}", "base"; "inherited response member")]
#[test_case("input", "OInput", "with [Base] { field: String }", "api"; "local request override")]
fn non_trait_reference_links_generated_member(role: &str, shape: &str, body: &str, origin: &str) {
    let api_source = format!("{HEADER}operation O {{ {role} := {body} }}");
    let base_source = format!("{HEADER}@mixin structure Base {{ field: String }}");
    let base = parse_document(&base_source).unwrap();
    let reference = format!("ns#{shape}$field");
    let caller_source = format!("{HEADER}@{reference} string S");
    let api = parse_document(&api_source).unwrap();
    let caller = parse_document(&caller_source).unwrap();
    let files = [("caller", &caller), ("api", &api), ("base", &base)];
    let report = assemble_with_diagnostics(&files);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(finding.kind, DiagnosticKind::NotATrait(reference.clone()));
    assert_eq!(finding.primary.source, "caller");
    assert_eq!(&caller_source[finding.primary.span.clone()], reference);
    let related = finding.related.as_ref().unwrap();
    assert_eq!(related.source, origin);
    let source = if origin == "api" {
        api_source
    } else {
        base_source
    };
    assert_eq!(&source[related.span.clone()], "field");
    assert_eq!(assemble(&files).unwrap_err(), finding.clone().into());
}

#[test_case("operation O {}", "smithy.api#Unit"; "omitted bypasses shadow")]
#[test_case("operation O { input: Unit }", "ns#Unit"; "explicit local shadow")]
#[test_case("operation O { input: smithy.api#Unit errors: [] }", "smithy.api#Unit"; "absolute prelude")]
fn unit_resolution(body: &str, expected: &str) {
    let document = parse_document(&format!("{HEADER}{body}\nstructure Unit {{}}")).unwrap();
    let model = assemble(&[("api", &document)]).unwrap();
    assert_eq!(
        model.shapes["ns#O"],
        ResolvedShape::Operation(ResolvedOperation {
            input: expected.into(),
            ..ResolvedOperation::default()
        })
    );
}

#[test_case(true; "first file import")]
#[test_case(false; "later file import")]
fn import_warning_preserves_cross_file_operation_error(first_file: bool) {
    let api = "use defs#Failure\noperation O { errors: [Failure] }";
    let defs = "structure Failure {}\napply Failure @error(\"client\")";
    let missing = "use absent#Missing\n";
    let (api_import, defs_import) = if first_file {
        (missing, "")
    } else {
        ("", missing)
    };
    let api_source = format!("{HEADER}{api_import}{api}");
    let defs_source = format!("$version: \"2.0\"\nnamespace defs\n{defs_import}{defs}");
    let api = parse_document(&api_source).unwrap();
    let defs = parse_document(&defs_source).unwrap();
    let files = [("api", &api), ("defs", &defs)];

    let report = assemble_with_diagnostics(&files);
    let [warning] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        warning.kind,
        DiagnosticKind::UnknownImport("absent#Missing".into())
    );
    let (file, source) = if first_file {
        ("api", &api_source)
    } else {
        ("defs", &defs_source)
    };
    assert_eq!(warning.primary.source, file);
    assert_eq!(&source[warning.primary.span.clone()], "absent#Missing");
    assert_eq!(assemble(&files).unwrap_err(), warning.clone().into());
    assert_eq!(
        report.model.unwrap().shapes["ns#O"],
        ResolvedShape::Operation(ResolvedOperation {
            errors: ["defs#Failure".into()].into(),
            ..ResolvedOperation::default()
        })
    );
}

#[test]
fn relationship_conflict_preserves_file_and_syntax_diagnostic_order() {
    let api = parse_document(&format!(
        "{HEADER}operation O {{ input := {{ m: Missing }} }}"
    ))
    .unwrap();
    let later_source =
        format!("{HEADER}use absent#Missing\napply OInput @Unknown\napply OInput @input(\"bad\")");
    let later = parse_document(&later_source).unwrap();
    let files = [("api", &api), ("later", &later)];
    let report = assemble_with_diagnostics(&files);
    let [target, import, annotation, conflict, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(invalid.primary, conflict.primary);
    assert!(matches!(
        invalid.kind,
        DiagnosticKind::InvalidTraitValue { .. }
    ));
    assert_eq!(
        target.kind,
        DiagnosticKind::UnknownTarget("ns#Missing".into())
    );
    assert_eq!(
        import.kind,
        DiagnosticKind::UnknownImport("absent#Missing".into())
    );
    assert_eq!(
        annotation.kind,
        DiagnosticKind::UnknownTrait("ns#Unknown".into())
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "ns#OInput".into(),
            trait_id: "smithy.api#input".into(),
        }
    );
    assert_eq!(
        &later_source[conflict.primary.span.clone()],
        "@input(\"bad\")"
    );
    assert_eq!(conflict.related.as_ref().unwrap().source, "api");
    assert_eq!(assemble(&files).unwrap_err(), target.clone().into());
}

#[test]
fn later_trait_definition_keeps_shadowed_relationship_spelling_ordinary() {
    let api = parse_document(&format!(
        "{HEADER}operation O {{ input: T }}\n@input(\"note\") structure T {{}}"
    ))
    .unwrap();
    let traits = parse_document(&format!("{HEADER}string input\napply input @trait")).unwrap();
    let model = assemble(&[("api", &api), ("traits", &traits)]).unwrap();
    assert_eq!(
        model.traits["ns#T"],
        [("ns#input".into(), MetadataValue::String("note".into()))].into()
    );
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test_case("@mixin ", "input := {}", "", "", "input", "input", "OInput"; "inline input")]
#[test_case("", "output: Reply", "structure Reply {}", "apply O @mixin", "output", "Reply", "Reply"; "named output with cross-file apply")]
#[test_case("@mixin ", "input: Unit", "structure Unit {}", "", "input", "Unit", "Unit"; "local Unit is not prelude Unit")]
fn operation_mixin_rejects_non_unit_io(
    annotation: &str,
    body: &str,
    definitions: &str,
    application: &str,
    property: &'static str,
    token: &str,
    name: &str,
) {
    let operation = format!("operation O {{ {body} }}\n{definitions}");
    let source = format!("{HEADER}{annotation}{operation}");
    let doc = parse_document(&source).unwrap();
    let applied = parse_document(&format!("{HEADER}{application}")).unwrap();
    let files = [("api", &doc), ("apply", &applied)];
    let kind = DiagnosticKind::InvalidOperationTarget {
        property,
        target: format!("ns#{name}"),
    };
    let report = assemble_with_diagnostics(&files);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(finding.kind, kind);
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&source[finding.primary.span.clone()], token);
    assert!(report.model.is_none());
    assert_eq!(assemble(&files).unwrap_err().span, finding.primary.span);
}

#[test_case("input", "OInput", r#","traits":{"smithy.api#input":{}}"#; "inline input graph")]
#[test_case("output", "Reply", ""; "named output graph")]
fn operation_mixin_rejects_non_unit_io_in_interchange(property: &str, target: &str, marker: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{"ns#O":{{"type":"operation","{property}":{{"target":"ns#{target}"}}}},"ns#{target}":{{"type":"structure","members":{{}}{marker}}}}}}}"#,
    );
    let mut model = from_json_ast(&json).unwrap();
    let invalid = json.replace(
        r#""type":"operation""#,
        r#""type":"operation","traits":{"smithy.api#mixin":{}}"#,
    );
    drop(model.traits.entry("ns#O".into()).or_default().insert(
        "smithy.api#mixin".into(),
        MetadataValue::Object(BTreeMap::new()),
    ));
    let message = format!("invalid operation {property} target ns#{target}");
    assert_eq!(from_json_ast(&invalid).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
    assert_eq!(to_idl(&model).unwrap_err(), message);
}

#[test_case("@mixin(\"bad\") operation O {}", ""; "declaration with omitted I/O")]
#[test_case("operation O { output: Unit }", "apply O @mixin(\"bad\")"; "later apply with explicit Unit")]
fn rejects_malformed_effective_operation_mixin(operation: &str, apply: &str) {
    let declaration = format!("{HEADER}{operation}");
    let application = format!("{HEADER}{apply}");
    let doc = parse_document(&declaration).unwrap();
    let applied = parse_document(&application).unwrap();
    let files = [("api", &doc), ("apply", &applied)];
    let report = assemble_with_diagnostics(&files);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    let (source, text) = if apply.is_empty() {
        ("api", declaration)
    } else {
        ("apply", application)
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::InvalidOperationMixin("ns#O".into())
    );
    assert_eq!(finding.primary.source, source);
    assert_eq!(&text[finding.primary.span.clone()], r#"@mixin("bad")"#);
    assert!(report.model.is_none());
    assert_eq!(assemble(&files).unwrap_err(), finding.clone().into());
}

#[test]
fn rejects_malformed_operation_mixin_in_interchange() {
    let invalid = r#"{"smithy":"2.0","shapes":{"ns#O":{"type":"operation","traits":{"smithy.api#mixin":"bad"}}}}"#;
    let mut model = from_json_ast(&invalid.replace(r#""bad""#, "{}")).unwrap();
    drop(model.traits.get_mut("ns#O").unwrap().insert(
        "smithy.api#mixin".into(),
        MetadataValue::String("bad".into()),
    ));
    let message = DiagnosticKind::InvalidOperationMixin("ns#O".into()).to_string();
    assert_eq!(from_json_ast(invalid).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
    assert_eq!(to_idl(&model).unwrap_err(), message);
}

#[test]
fn later_malformed_mixin_conflicts_with_effective_object_marker() {
    let api = parse_document(&format!("{HEADER}@mixin operation O {{}}")).unwrap();
    let source = format!("{HEADER}apply O @mixin(\"bad\")");
    let applied = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("apply", &applied)]);
    let [finding, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(invalid.primary, finding.primary);
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { reason, .. }
        if reason.contains("expected structure"))
    );
    assert_eq!(
        finding.kind,
        DiagnosticKind::TraitConflict {
            target: "ns#O".into(),
            trait_id: "smithy.api#mixin".into(),
        }
    );
    assert_eq!(finding.primary.source, "apply");
    assert_eq!(&source[finding.primary.span.clone()], r#"@mixin("bad")"#);
    assert_eq!(finding.related.as_ref().unwrap().source, "api");
}

#[test_case("", "@mixin"; "omitted Unit")]
#[test_case("input: Unit output: smithy.api#Unit", "@documentation(\"local\") @mixin(localTraits: [\"smithy.api#documentation\"])"; "explicit Unit with object marker")]
fn operation_mixin_preserves_unit_and_errors(io: &str, marker: &str) {
    let doc = parse_document(&format!(
        "{HEADER}{marker} operation O {{ {io} errors: [E] }}\n@error(\"client\") structure E {{}}"
    ))
    .unwrap();
    let model = assemble(&[("api", &doc)]).unwrap();
    assert_eq!(
        model.shapes["ns#O"],
        ResolvedShape::Operation(ResolvedOperation {
            errors: ["ns#E".into()].into(),
            ..ResolvedOperation::default()
        })
    );
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let idl = to_idl(&model).unwrap();
    let doc = parse_document(idl.values().next().unwrap()).unwrap();
    assert_eq!(assemble(&[("idl", &doc)]).unwrap(), model);
}

#[test]
fn errors_use_effective_traits_and_absolute_identity() {
    let document = parse_document(&format!(
        "{HEADER}operation O {{ errors: [E ns#E] }}\nstructure E {{}}\napply E @error(\"server\")"
    ))
    .unwrap();
    let model = assemble(&[("api", &document)]).unwrap();
    let ResolvedShape::Operation(operation) = &model.shapes["ns#O"] else {
        panic!()
    };
    assert_eq!(operation.errors, ["ns#E"]);
}

#[test]
fn generated_name_collides_across_files() {
    let source = format!("{HEADER}operation O {{ output := {{}} }}");
    let api = parse_document(&source).unwrap();
    let types = parse_document(&format!("{HEADER}string OOutput")).unwrap();
    let report = assemble_with_diagnostics(&[("types", &types), ("api", &api)]);
    let first = &report.diagnostics[0];
    assert_eq!(
        first.kind,
        DiagnosticKind::DuplicateShape("ns#OOutput".into())
    );
    assert_eq!(&source[first.primary.span.clone()], "output");
    assert_eq!(first.related.as_ref().unwrap().source, "types");
}

#[test_case(false; "generated first")]
#[test_case(true; "explicit first")]
fn generated_case_collision(explicit_first: bool) {
    let api_source = format!("{HEADER}operation Read {{ input := {{}} }}");
    let types_source = format!("{HEADER}structure READINPUT {{}}");
    let api = parse_document(&api_source).unwrap();
    let types = parse_document(&types_source).unwrap();
    let mut files = [
        (("api", &api), &api_source, "input", "ns#ReadInput"),
        (
            ("types", &types),
            &types_source,
            "READINPUT",
            "ns#READINPUT",
        ),
    ];
    if explicit_first {
        files.swap(0, 1);
    }
    let [
        (first, first_source, first_token, previous),
        (second, second_source, second_token, id),
    ] = files;
    let report = assemble_with_diagnostics(&[first, second]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::ShapeCaseCollision(id.into(), previous.into())
    );
    assert_eq!(finding.primary.source, second.0);
    assert_eq!(&second_source[finding.primary.span.clone()], second_token);
    let related = finding.related.as_ref().unwrap();
    assert_eq!(related.source, first.0);
    assert_eq!(&first_source[related.span.clone()], first_token);
}

#[test]
fn json_rejects_case_collision_with_operation_io() {
    let doc = parse_document(&format!("{HEADER}operation Read {{ input := {{}} }}")).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    let conflicting = json.replacen(
        r#""shapes":{"#,
        r#""shapes":{"ns#READINPUT":{"type":"structure","members":{}},"#,
        1,
    );
    assert!(
        from_json_ast(&conflicting)
            .unwrap_err()
            .contains("case-insensitive shape ID collision")
    );
    assert!(
        model
            .shapes
            .insert("ns#READINPUT".into(), ResolvedShape::Structure(vec![]))
            .is_none()
    );
    assert!(
        to_json_ast(&model)
            .unwrap_err()
            .contains("case-insensitive shape ID collision")
    );
    assert!(
        to_idl(&model)
            .unwrap_err()
            .contains("case-insensitive shape ID collision")
    );
}

#[test_case("smithy.api", true; "own namespace")]
#[test_case("ns", false; "external namespace")]
fn operation_private_prelude_visibility(namespace: &str, visible: bool) {
    let source = format!(
        "$version: \"2.0\"\nnamespace {namespace}\noperation Read {{ input: smithy.api#TraitDiffRule }}"
    );
    let doc = parse_document(&source).unwrap();
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{"{namespace}#Read":{{"type":"operation","input":{{"target":"smithy.api#TraitDiffRule"}}}}}}}}"#
    );
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    if visible {
        assert!(report.diagnostics.is_empty(), "{report:?}");
        let model = report.model.unwrap();
        assert_eq!(from_json_ast(&json).unwrap(), model);
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
        let files = to_idl(&model).unwrap();
        let doc = parse_document(files.values().next().unwrap()).unwrap();
        assert_eq!(assemble(&[("idl", &doc)]).unwrap(), model);
    } else {
        let kind = DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into());
        assert_eq!(report.diagnostics[0].kind, kind);
        assert_eq!(from_json_ast(&json).unwrap_err(), kind.to_string());
    }
}

#[test_case("input: T", "@private\nstructure T {}", true; "annotated private input")]
#[test_case("output: T", "structure T {}\napply T @private", true; "applied private output")]
#[test_case("errors: [T]", "@error(\"client\") structure T {}\napply T @private", true; "applied private error")]
#[test_case("input: T", "@private\nstructure T {}", false; "local private input")]
#[test_case("output: T", "structure T {}\napply T @private", false; "local private output")]
#[test_case("errors: [T]", "@private @error(\"client\") structure T {}", false; "local private error")]
fn operation_private_user_visibility(body: &str, definition: &str, external: bool) {
    let types = parse_document(&format!("namespace types\n{definition}")).unwrap();
    let source = format!("namespace types\noperation O {{ {body} }}");
    let local = parse_document(&source).unwrap();
    let local_model = assemble(&[("api", &local), ("types", &types)]).unwrap();
    let json = to_json_ast(&local_model).unwrap();
    if !external {
        assert_eq!(from_json_ast(&json).unwrap(), local_model);
        return;
    }

    let source = format!("{HEADER}use types#T\noperation O {{ {body} }}");
    let api = parse_document(&source).unwrap();
    let kind = DiagnosticKind::UnknownTarget("types#T".into());
    let report = assemble_with_diagnostics(&[("api", &api), ("types", &types)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(finding.kind, kind);
    assert_eq!(&source[finding.primary.span.clone()], "T");
    assert!(report.model.is_none());
    assert_eq!(
        from_json_ast(&json.replace("types#O", "ns#O")).unwrap_err(),
        kind.to_string()
    );
}

#[test_case("input", "@input"; "conflicting operation claims input")]
#[test_case("output", "@output"; "conflicting operation claims output")]
fn conflicting_operation_claims_dedicated_io_in_its_document(role: &str, marker: &str) {
    let first = parse_document(&format!("{HEADER}operation O {{}}")).unwrap();
    let second = parse_document(&format!(
        "{HEADER}operation O {{ {role}: T }}\noperation P {{ {role}: T }}\n{marker} structure T {{}}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("second", &second)]);
    let [reuse, finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(reuse.kind, DiagnosticKind::ReusedOperationIo("ns#T".into()));
    assert_eq!(
        finding.kind,
        DiagnosticKind::IncompatibleShape("ns#O".into())
    );
}

#[test_case(
    &format!("{HEADER}operation O {{}}\noperation O {{ input := {{}} }}\nstructure OInput {{}}"),
    &DiagnosticKind::DuplicateShape("ns#O".into());
    "duplicate user operation"
)]
#[test_case(
    "$version: \"2\"\nnamespace smithy.api\noperation unit { input := {} }\nstructure unitInput {}",
    &DiagnosticKind::ShapeCaseCollision("smithy.api#unit".into(), "smithy.api#Unit".into());
    "reserved prelude case variant"
)]
fn discarded_operation_does_not_declare_inline_io(source: &str, expected: &DiagnosticKind) {
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(&finding.kind, expected);
}

#[test_case("input", "ReadInput"; "colliding inline input")]
#[test_case("output", "ReadOutput"; "colliding inline output")]
fn discarded_inline_io_does_not_resolve_members_or_claim_target(role: &str, name: &str) {
    let types_source = format!("{HEADER}@{role} structure {name} {{}}");
    let api_source = format!(
        "{HEADER}operation Read {{ {role} := {{ bad: Missing }} }}\noperation Real {{ {role}: {name} }}"
    );
    let types = parse_document(&types_source).unwrap();
    let api = parse_document(&api_source).unwrap();
    let report = assemble_with_diagnostics(&[("types", &types), ("api", &api)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::DuplicateShape(format!("ns#{name}"))
    );
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&api_source[finding.primary.span.clone()], role);
    let related = finding.related.as_ref().unwrap();
    assert_eq!(related.source, "types");
    assert_eq!(&types_source[related.span.clone()], name);
}

#[test_case("input", "Unit", "output: T"; "duplicate named input")]
#[test_case("output", "Unit", "input := { bad: Missing }"; "duplicate inline output")]
#[test_case("errors", "[]", "input: Missing"; "duplicate errors list")]
fn public_ast_rejects_duplicate_operation_properties(
    role: &'static str,
    first: &str,
    second: &str,
) {
    let source = format!(
        "{HEADER}operation O {{\n    {role}: {first}\n    {second}\n}}\nstructure T {{}}\nstructure OInput {{}}"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!()
    };
    let ShapeKind::Operation { properties, .. } = &mut shape.kind else {
        panic!()
    };
    let value = match &properties[1].kind {
        Property::Input(io) | Property::Output(io) => io.clone(),
        Property::Errors(_) => panic!(),
    };
    properties[1].kind = match properties[0].kind {
        Property::Input(_) => Property::Input(value),
        Property::Output(_) => Property::Output(value),
        Property::Errors(_) => {
            let OperationIo::Named(target) = value else {
                panic!()
            };
            Property::Errors(vec![target])
        }
    };
    let duplicate = properties[1].span.clone();
    let original = properties[0].span.clone();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::DuplicateOperationProperty(role)
    );
    assert_eq!(finding.primary.span, duplicate);
    assert_eq!(finding.related.as_ref().unwrap().span, original);
    assert_eq!(assemble(&files).unwrap_err().span, duplicate);
}

#[test]
fn keeps_operation_body_documentation_and_dangling_warnings() {
    let source = format!(
        "{HEADER}operation O {{\n    /// Property note\n    input: Unit\n    /// Trailing note\n}}\n\
         /// Next shape\nstructure Next {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let [_, _, operation, next_comment, next_shape] = doc.statements.as_slice() else {
        panic!("{:?}", doc.statements)
    };
    let StatementKind::Shape(shape) = &operation.kind else {
        panic!()
    };
    let ShapeKind::Operation { documentation, .. } = &shape.kind else {
        panic!()
    };
    assert_eq!(
        documentation
            .iter()
            .map(|line| line.value.as_str())
            .collect::<Vec<_>>(),
        ["/// Property note", "/// Trailing note"]
    );
    assert!(
        matches!(&next_comment.kind, StatementKind::Documentation(line) if line == "/// Next shape")
    );
    assert!(matches!(&next_shape.kind, StatementKind::Shape(shape)
            if shape.annotations.documentation.as_ref().unwrap().value == "Next shape"));
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_some());
    let [property, trailing] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(property.kind, DiagnosticKind::DanglingDocumentation);
    assert_eq!(trailing.kind, DiagnosticKind::DanglingDocumentation);
    assert_eq!(documentation[0].span, property.primary.span);
    assert_eq!(documentation[1].span, trailing.primary.span);
    assert_eq!(&source[property.primary.span.clone()], "/// Property note");
    assert_eq!(&source[trailing.primary.span.clone()], "/// Trailing note");
}

#[test_case("input"; "request documentation")]
#[test_case("output"; "response documentation")]
fn keeps_inline_documentation_inside_operation(role: &str) {
    let source = format!(
        "{HEADER}operation O {{ {role} :=\n    /// First\n    /// Second\n    @sensitive {{}}\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let [_, _, statement] = doc.statements.as_slice() else {
        panic!("{:?}", doc.statements)
    };
    let StatementKind::Shape(shape) = &statement.kind else {
        panic!()
    };
    let ShapeKind::Operation {
        properties,
        documentation,
    } = &shape.kind
    else {
        panic!()
    };
    assert_eq!(documentation.as_slice(), []);
    let (Property::Input(OperationIo::Inline(shape))
    | Property::Output(OperationIo::Inline(shape))) = &properties[0].kind
    else {
        panic!()
    };
    let ShapeKind::Structure { documentation, .. } = &shape.kind else {
        panic!()
    };
    assert_eq!(
        documentation
            .iter()
            .map(|doc| doc.value.as_str())
            .collect::<Vec<_>>(),
        ["/// First", "/// Second"]
    );
    let model = assemble(&[("api", &doc)]).unwrap();
    assert_eq!(
        model.traits[&format!("ns#{}", shape.name.value)]["smithy.api#documentation"],
        MetadataValue::String("First\nSecond".into())
    );
}

#[test]
fn explicit_inline_marker_conflict_follows_unknown_trait() {
    let source = format!(r#"{HEADER}operation O {{ input := @Missing @input("bad") {{}} }}"#);
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let first = assemble(&files).unwrap_err();
    assert_eq!(&source[first.span], "Missing");
    let report = assemble_with_diagnostics(&files);
    let [unknown, conflict, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(invalid.primary, conflict.primary);
    assert!(matches!(
        invalid.kind,
        DiagnosticKind::InvalidTraitValue { .. }
    ));
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownTrait("ns#Missing".into())
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "ns#OInput".into(),
            trait_id: "smithy.api#input".into(),
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], r#"@input("bad")"#);
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        "input"
    );
}

#[test_case("input", "OInput", true; "input apply first")]
#[test_case("input", "OInput", false; "input declaration first")]
#[test_case("output", "OOutput", true; "output apply first")]
#[test_case("output", "OOutput", false; "output declaration first")]
fn cross_file_inline_marker_conflict_points_to_apply(
    role: &str,
    target: &str,
    is_apply_first: bool,
) {
    let annotation = format!(r#"@{role}("bad")"#);
    let apply = format!("{HEADER}apply {target} {annotation}");
    let operation = format!("{HEADER}operation O {{ {role} := {{}} }}");
    let apply_doc = parse_document(&apply).unwrap();
    let operation_doc = parse_document(&operation).unwrap();
    let mut files = [("apply", &apply_doc), ("operation", &operation_doc)];
    if !is_apply_first {
        files.reverse();
    }

    let report = assemble_with_diagnostics(&files);
    let [conflict, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(invalid.primary, conflict.primary);
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { reason, .. } if reason.contains("expected structure"))
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: format!("ns#{target}"),
            trait_id: format!("smithy.api#{role}"),
        }
    );
    assert_eq!(conflict.primary.source, "apply");
    assert_eq!(&apply[conflict.primary.span.clone()], annotation);
    let related = conflict.related.as_ref().unwrap();
    assert_eq!(related.source, "operation");
    assert_eq!(&operation[related.span.clone()], role);

    let first = assemble(&files).unwrap_err();
    assert_eq!(first.source, conflict.primary.source);
    assert_eq!(first.span, conflict.primary.span);
}

#[test_case(true, ["apply", "inline"]; "apply first")]
#[test_case(false, ["inline", "apply"]; "declaration first")]
fn other_inline_traits_merge_in_file_order(is_apply_first: bool, expected: [&str; 2]) {
    let apply = parse_document(&format!(
        r#"{HEADER}apply OInput {{ @input @tags(["apply"]) }}"#
    ))
    .unwrap();
    let operation = parse_document(&format!(
        r#"{HEADER}operation O {{ input := @tags(["inline"]) {{}} }}"#
    ))
    .unwrap();
    let mut files = [("apply", &apply), ("operation", &operation)];
    if !is_apply_first {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(
        model.traits["ns#OInput"]["smithy.api#tags"],
        MetadataValue::Array(expected.map(|tag| MetadataValue::String(tag.into())).into())
    );
}

#[test_case("input := { bad: First } output: Second"; "inline before named")]
#[test_case("errors: [First] output := { bad: Second }"; "error before inline")]
#[test_case("output := { bad: First } input := { bad: Second }"; "reversed inline roles")]
fn operation_target_diagnostic_order(body: &str) {
    let source = format!("{HEADER}operation Read {{ {body} }}");
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let [first, second] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    for (finding, name) in [(first, "First"), (second, "Second")] {
        assert_eq!(
            finding.kind,
            DiagnosticKind::UnknownTarget(format!("ns#{name}"))
        );
        assert_eq!(&source[finding.primary.span.clone()], name);
    }
    assert_eq!(assemble(&files).unwrap_err().span, first.primary.span);
}

#[test]
fn suffix_overrides_apply_only_to_inline_io_in_their_file() {
    let custom = parse_document(
        "$operationInputSuffix: \"Request\"\n$unknown: true\n$operationOutputSuffix: \"Reply\"\n\
         namespace ns\noperation Read { input := {} output := {} }\n\
         operation Named { input: Request output: Reply }\nstructure Request {}\nstructure Reply {}",
    )
    .unwrap();
    let defaults =
        parse_document("namespace ns\noperation Write { input := {} output := {} }").unwrap();
    let model = assemble(&[("custom", &custom), ("defaults", &defaults)]).unwrap();
    for (name, input, output) in [
        ("Read", "ReadRequest", "ReadReply"),
        ("Named", "Request", "Reply"),
        ("Write", "WriteInput", "WriteOutput"),
    ] {
        assert_eq!(
            model.shapes[&format!("ns#{name}")],
            ResolvedShape::Operation(ResolvedOperation {
                input: format!("ns#{input}"),
                output: format!("ns#{output}"),
                ..ResolvedOperation::default()
            })
        );
    }
}

#[test_case("", "input := {}", "input"; "empty suffix collides with operation")]
#[test_case("Output", "input := {} output := {}", "output"; "generated siblings collide")]
fn generated_collision(suffix: &str, body: &str, token: &str) {
    let source = format!("$operationInputSuffix: \"{suffix}\"\n{HEADER}operation O {{ {body} }}");
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("api", &doc)]).unwrap_err();
    assert!(error.message.contains("duplicate shape ID"));
    assert_eq!(&source[error.span], token);
}

#[test]
fn invalid_generated_name() {
    let source =
        format!("$operationOutputSuffix: \"-Reply\"\n{HEADER}operation O {{ output := {{}} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "invalid generated operation shape name");
    assert_eq!(&source[error.span], "output");
}

#[test]
fn missing_import_does_not_fall_back_to_local_structure() {
    let source = format!("{HEADER}use other#I\noperation O {{ input: I }}");
    let doc = parse_document(&source).unwrap();
    let local = parse_document(&format!("{HEADER}structure I {{}}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc), ("local", &local)]);
    let [warning, error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, DiagnosticKind::UnknownTarget("other#I".into()));
    assert_eq!(error.related.as_ref(), Some(&warning.primary));
    assert!(report.model.is_none());
}

#[test_case("operation P { input: OInput }", &DiagnosticKind::ReusedOperationIo("ns#OInput".into()); "shared dedicated input")]
#[test_case("structure S { a: OInput }", &DiagnosticKind::InvalidMemberTarget("ns#OInput".into()); "member to generated input")]
#[test_case("structure S { a: O }", &DiagnosticKind::InvalidMemberTarget("ns#O".into()); "member to operation")]
fn rejects_misuse(extra: &str, expected: &DiagnosticKind) {
    let doc = parse_document(&format!("{HEADER}operation O {{ input := {{}} }}\n{extra}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert_eq!(&report.diagnostics[0].kind, expected);
}

#[test_case(r#""input":{"target":"ns#Missing"}"#, "unknown target"; "missing input")]
#[test_case(r#""output":{"target":"smithy.api#String"}"#, "invalid operation output"; "scalar output")]
#[test_case(r#""errors":[{"target":"smithy.api#Unit"}]"#, "invalid operation errors"; "invalid error")]
#[test_case(r#""input":{"target":"ns#O","traits":{}}"#, "unknown field"; "reference traits")]
#[test_case(r#""errors":[{"target":"ns#O","target":"ns#O"}]"#, "duplicate key"; "duplicate reference field")]
#[test_case(r#""input":["smithy.api#Unit"]"#, "JSON object"; "array reference")]
#[test_case(r#""members":{}"#, "unknown field"; "unexpected members")]
fn rejects_json_relationship(field: &str, reason: &str) {
    let json = format!(r#"{{"smithy":"2.0","shapes":{{"ns#O":{{"type":"operation",{field}}}}}}}"#);
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test_case("input", r#""input":{"target":"ns#T"}"#, ""; "mixin input")]
#[test_case("output", r#""output":{"target":"ns#T"}"#, ""; "mixin output")]
#[test_case("errors", r#""errors":[{"target":"ns#T"}]"#, r#""smithy.api#error":"client""#; "mixin error")]
fn json_reader_and_both_writers_reject_mixin_targets(role: &str, field: &str, marker: &str) {
    let json = |traits: &str| {
        format!(
            r#"{{"smithy":"2.0","shapes":{{"ns#O":{{"type":"operation",{field}}},"ns#T":{{"type":"structure","members":{{}},"traits":{{{traits}}}}}}}}}"#
        )
    };
    let mut model = from_json_ast(&json(marker)).unwrap();
    let trait_id = "smithy.api#mixin".into();
    let value = MetadataValue::Object(BTreeMap::new());
    assert!(
        model
            .traits
            .entry("ns#T".into())
            .or_default()
            .insert(trait_id, value)
            .is_none()
    );
    let separator = if marker.is_empty() { "" } else { "," };
    let mixed = json(&format!(r#"{marker}{separator}"smithy.api#mixin":{{}}"#));
    assert_eq!(
        from_json_ast(&mixed).unwrap_err(),
        format!("invalid operation {role} target ns#T")
    );
    assert!(
        to_json_ast(&model)
            .unwrap_err()
            .contains(&format!("invalid operation {role} target ns#T"))
    );
    assert!(
        to_idl(&model)
            .unwrap_err()
            .contains(&format!("invalid operation {role} target ns#T"))
    );
}

#[test_case("input: T", "input", "input", "{}", ""; "named input marker must be an object")]
#[test_case("output: T", "output", "output", r#"{"note":true}"#, ""; "named output marker must be an object")]
#[test_case("errors: [T]", "errors", "error", r#""client""#, ""; "error marker must classify the error")]
#[test_case("input: T", "input", "private", "{}", ""; "private input marker must be an object")]
#[test_case("output: T", "output", "private", "{}", ""; "private output marker must be an object")]
#[test_case("errors: [T]", "errors", "private", "{}", r#"@error("client") "#; "private error marker must be an object")]
fn rejects_invalid_effective_operation_trait(
    body: &str,
    role: &'static str,
    id: &str,
    valid: &str,
    annotations: &str,
) {
    let source =
        format!("{HEADER}operation O {{ {body} }}\n{annotations}structure T {{}}\napply T @{id}");
    let valid_doc = parse_document(&format!("{source}({valid})")).unwrap();
    let mut model = assemble_with_diagnostics(&[("api", &valid_doc)])
        .model
        .unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    assert!(to_idl(&model).is_ok());

    let id = format!("smithy.api#{id}");
    let invalid_json = json.replace(&format!(r#""{id}":{valid}"#), &format!(r#""{id}":"oops""#));
    *model.traits.get_mut("ns#T").unwrap().get_mut(&id).unwrap() =
        MetadataValue::String("oops".into());

    let source = format!(r#"{source}("oops")"#);
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let expected = DiagnosticKind::InvalidOperationTarget {
        property: role,
        target: "ns#T".into(),
    };
    let [finding, schema] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&schema.kind, DiagnosticKind::InvalidTraitValue { trait_id, target, .. } if trait_id == &id && target=="ns#T")
    );
    assert_eq!(finding.kind, expected);
    let target = source.find('T').unwrap();
    assert_eq!(finding.primary.span, target..target + 1);
    assert_eq!(
        assemble(&[("api", &doc)]).unwrap_err().span,
        finding.primary.span
    );
    let message = expected.to_string();
    assert_eq!(from_json_ast(&invalid_json).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
    assert_eq!(to_idl(&model).unwrap_err(), message);
}

#[test_case("@trait operation O {}\n@O string S", ""; "direct annotation")]
#[test_case("operation O {}\n@O string S", "apply O @smithy.api#trait"; "later apply in another file")]
fn rejects_operation_trait_definition(definitions: &str, application: &str) {
    let definitions = format!("{HEADER}{definitions}");
    let applied = format!("{HEADER}{application}");
    let model = parse_document(&definitions).unwrap();
    let apply = parse_document(&applied).unwrap();
    let files = [("api", &model), ("apply", &apply)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let expected = DiagnosticKind::InvalidOperationTraitDefinition("ns#O".into());
    let definition_error = report
        .diagnostics
        .iter()
        .find(|finding| finding.kind == expected)
        .unwrap();
    let (file, source, annotation) = if application.is_empty() {
        ("api", &definitions, "@trait")
    } else {
        ("apply", &applied, "@smithy.api#trait")
    };
    assert_eq!(definition_error.primary.source, file);
    assert_eq!(&source[definition_error.primary.span.clone()], annotation);
    assert!(report.diagnostics.iter().any(|finding| {
        finding.kind == DiagnosticKind::NotATrait("ns#O".into())
            && finding.primary.source == "api"
            && &definitions[finding.primary.span.clone()] == "O"
    }));
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, report.diagnostics[0].primary.span);
    assert_eq!(strict.source, report.diagnostics[0].primary.source);
}

#[test]
fn json_reader_and_both_writers_reject_operation_trait_definition() {
    let invalid = r#"{"smithy":"2.0","shapes":{"ns#O":{"type":"operation","traits":{"smithy.api#trait":{}}}}}"#;
    let message = "smithy.api#trait cannot apply to operation ns#O";
    assert_eq!(from_json_ast(invalid).unwrap_err(), message);

    let mut model =
        from_json_ast(r#"{"smithy":"2.0","shapes":{"ns#O":{"type":"operation"}}}"#).unwrap();
    drop(model.traits.entry("ns#O".into()).or_default().insert(
        "smithy.api#trait".into(),
        MetadataValue::Object(BTreeMap::new()),
    ));
    assert_eq!(model.trait_kind("ns#O"), None);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
    assert_eq!(to_idl(&model).unwrap_err(), message);
}

#[test]
fn both_writers_validate_mutated_operations() {
    let mut model =
        from_json_ast(r#"{"smithy":"2.0","shapes":{"ns#O":{"type":"operation"}}}"#).unwrap();
    let Some(ResolvedShape::Operation(operation)) = model.shapes.get_mut("ns#O") else {
        panic!()
    };
    assert_eq!(operation, &ResolvedOperation::default());
    operation.input = "ns#O".into();
    assert!(to_json_ast(&model).is_err());
    assert!(to_idl(&model).is_err());
}
