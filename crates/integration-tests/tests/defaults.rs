//! Smithy 2.0 defaults through the public parser, assembler and interchange APIs.

use std::fmt::Write as _;

use rusty_smithy_ast::{Node, NodeKind, ShapeKind, StatementKind};
use rusty_smithy_build as _;
use rusty_smithy_build_executable as _;
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, ENUM_VALUE, MetadataValue, Model, Severity, assemble,
    assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use rusty_smithy_smithplates as _;
use serde_json as _;
use tempfile as _;
use test_case::test_case;

const DATA: &str = include_str!("../fixtures/defaults/data.smithy");
const JSON: &str = include_str!("../fixtures/defaults/expected/model.json");
const JAVA_IDL: &str = include_str!("../fixtures/defaults/expected/idl/example.smithy");
const DECIMAL_SCALE: &str = include_str!("../fixtures/defaults/decimal-scale.smithy");

#[test_case("header", true; "catalog wire value")]
#[test_case("HEADER", false; "catalog member name")]
fn checks_catalog_enum_default(value: &str, valid: bool) {
    let source = format!(
        "$version: \"2.0\"\nnamespace smithy.api\nstructure KeySetting {{ location: HttpApiKeyLocations = \"{value}\"\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("auth", &doc)]);
    if valid {
        let model = report.model.unwrap();
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    } else {
        assert!(matches!(
            report.diagnostics[0].kind,
            Kind::InvalidDefaultValue(_)
        ));
    }
}

#[test]
fn preserves_assignment_and_omission() {
    let input =
        "$version: \"2.0\"\nnamespace a\nstructure S { @required a: String = null,\r\n b: String }";
    let doc = parse_document(input).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let fields = shape.kind.members();
    assert_eq!(&input[fields[0].span.clone()], "@required a: String = null");
    let node = fields[0].default.as_ref().unwrap();
    assert_eq!(node.kind, NodeKind::Null);
    assert_eq!(&input[node.span.clone()], "null");
    assert!(fields[1].default.is_none());
}

fn model(source: &str) -> Model {
    let doc = parse_document(source).unwrap();
    assemble(&[("example.smithy", &doc)]).unwrap()
}

#[test_case("@length(min: 1) @default([]) list L {member: String}"; "empty list minimum")]
#[test_case("@length(min: 1) @default({}) map M {key: String value: String}"; "empty map minimum")]
#[test_case("@range(min: 2) @default(1) intEnum E { ONE = 1\n}"; "integer enum range")]
#[test_case("@pattern(\"^B\") @default(\"A\") enum E { A }"; "string enum pattern")]
#[test_case("@idRef(selector:\"integer\") @default(\"smithy.api#String\") string T"; "idRef selector")]
#[test_case("@range(max: 1.00000000000000001) @default(1.00000000000000002) bigDecimal D"; "exact decimal")]
#[test_case("@range(max: \"1.00000000000000001\") @default(1.00000000000000002) bigDecimal D"; "quoted exact range bound")]
#[test_case(r#"@range(max: "1.25") @default("NaN") double T"#; "NaN with quoted maximum")]
#[test_case("@length(max: 1) @default(\"AAA\") blob B"; "unpadded blob exceeds decoded length")]
#[test_case("@pattern(\"^B\") string T\nstructure S { @length(min: 1) v: T = \"A\"\n}"; "unrelated constraint retains target pattern")]
#[test_case("@enum([{value: \"ok\"}]) string T\nstructure S { v: T = \"bad\"\n}"; "deprecated enum on member target")]
#[test_case(r#"@idRef(failWhenMissing: true) @default("a#Missing") string T"#; "idRef missing shape")]
fn rejects_constrained_default(body: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d] if matches!(d.kind, Kind::DefaultConstraint(..))),
        "{report:?}"
    );
}

#[test_case(r#"@length(min: "2")"#, r#""x""#, "string", "length", "$.min: expected long"; "quoted length minimum")]
#[test_case("@length(min: 1.5)", r#""x""#, "string", "length", "$.min: expected long"; "fractional length minimum")]
#[test_case("@length(min: 9223372036854775808)", r#""x""#, "string", "length", "$.min: expected long"; "overflowing length minimum")]
#[test_case("@range(min: true)", r#""NaN""#, "double", "range", "$.min: expected bigDecimal"; "boolean range minimum")]
#[test_case(r#"@range(min: "NaN")"#, r#""NaN""#, "double", "range", "$.min: expected bigDecimal"; "nonnumeric quoted range minimum")]
#[test_case("@range()", r#""NaN""#, "double", "range", "requires min or max"; "empty range")]
#[test_case("@length(max: -1)", r#""x""#, "string", "length", "max must be nonnegative"; "negative length skips default comparison")]
#[test_case("@range(min: 2, max: 1)", "1", "integer", "range", "min 2 exceeds max 1"; "reversed range skips default comparison")]
#[test_case("@range(min: 128)", "0", "byte", "range", "does not fit byte"; "invalid bound suppresses zero warning")]
#[test_case("@enum([])", r#""bad""#, "string", "enum", "length min 1"; "empty deprecated enum")]
#[test_case(r#"@enum([{name: "OK"}])"#, r#""bad""#, "string", "enum", "missing required member value"; "missing deprecated enum wire value")]
#[test_case(r#"@enum([{value: "ok", name: true}])"#, r#""bad""#, "string", "enum", ".name: expected string"; "malformed deprecated enum name")]
#[test_case(r#"@pattern("[")"#, r#""x""#, "string", "pattern", "invalid pattern"; "malformed pattern")]
fn malformed_constraint_reports_only_trait_error(
    annotation: &str,
    value: &str,
    kind: &str,
    trait_name: &str,
    reason: &str,
) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{annotation} @default({value}) {kind} T");
    let doc = parse_document(&source).unwrap();
    let files = [("constraints", &doc)];
    let error = assemble(&files).unwrap_err();
    assert!(error.message.contains(reason), "{error:?}");
    assert_eq!(&source[error.span], annotation);
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d]
            if matches!(&d.kind, Kind::InvalidTraitValue { trait_id, .. }
                if trait_id == &format!("smithy.api#{trait_name}"))),
        "{report:?}"
    );
}

#[test_case("range", "double", "NaN", "max", "min", "1", "bigDecimal"; "range malformed maximum")]
#[test_case("range", "double", "NaN", "min", "max", "1", "bigDecimal"; "range malformed minimum")]
#[test_case("length", "string", "x", "max", "min", "2", "long"; "length malformed maximum")]
#[test_case("length", "string", "x", "min", "max", "0", "long"; "length malformed minimum")]
fn mixed_bounds_report_only_the_malformed_trait(
    trait_name: &str,
    kind: &str,
    value: &str,
    malformed: &str,
    valid: &str,
    limit: &str,
    bound_kind: &str,
) {
    let header = "$version: \"2.0\"\nnamespace a\n";
    let shape = format!("@default(\"{value}\") {kind} T");
    let annotation = format!("@{trait_name}({malformed}: true, {valid}: {limit})");
    let source = format!("{header}{annotation} {shape}");
    let doc = parse_document(&source).unwrap();
    let files = [("constraints", &doc)];
    let trait_id = format!("smithy.api#{trait_name}");
    let reason = format!("$.{malformed}: expected {bound_kind}");
    let error = assemble(&files).unwrap_err();
    assert!(error.message.contains(&reason), "{error:?}");
    assert_eq!(&source[error.span], annotation);
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d]
            if matches!(&d.kind, Kind::InvalidTraitValue { trait_id: id, .. } if id == &trait_id)),
        "{report:?}"
    );

    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{"a#T":{{"type":"{kind}","traits":{{"smithy.api#default":"{value}","{trait_id}":{{"{malformed}":true,"{valid}":{limit}}}}}}}}}}}"#
    );
    let mut assembled = model(&format!("{header}{shape}"));
    drop(
        assembled.traits.get_mut("a#T").unwrap().insert(
            trait_id,
            MetadataValue::Object(
                [
                    (malformed.into(), MetadataValue::Boolean(true)),
                    (valid.into(), MetadataValue::Number(limit.into())),
                ]
                .into(),
            ),
        ),
    );
    for error in [
        from_json_ast(&json).unwrap_err(),
        to_json_ast(&assembled).unwrap_err(),
        to_idl(&assembled).unwrap_err(),
    ] {
        assert!(error.contains(&reason), "{error}");
    }
}

#[test_case("selector"; "numeric selector")]
#[test_case("errorMessage"; "numeric error message")]
fn malformed_id_ref_defaults_report_the_trait(field: &str) {
    let header = "$version: \"2.0\"\nnamespace a\n";
    let shape = r#"@default("a#Missing") string T"#;
    let annotation = format!("@idRef(failWhenMissing: true, {field}: 1)");
    let source = format!("{header}{annotation} {shape}");
    let doc = parse_document(&source).unwrap();
    let files = [("constraints", &doc)];
    let reason = format!("$.{field}: expected string");
    let error = assemble(&files).unwrap_err();
    assert!(error.message.contains(&reason), "{error:?}");
    assert_eq!(&source[error.span], annotation);
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d]
            if matches!(&d.kind, Kind::InvalidTraitValue { trait_id, .. }
                if trait_id == "smithy.api#idRef")),
        "{report:?}"
    );

    let mut assembled = model(&format!("{header}{shape}"));
    let json = to_json_ast(&assembled).unwrap().replace(
        r#""smithy.api#default":"a#Missing""#,
        &format!(
            r#""smithy.api#default":"a#Missing","smithy.api#idRef":{{"failWhenMissing":true,"{field}":1}}"#
        ),
    );
    drop(
        assembled.traits.get_mut("a#T").unwrap().insert(
            "smithy.api#idRef".into(),
            MetadataValue::Object(
                [
                    ("failWhenMissing".into(), MetadataValue::Boolean(true)),
                    (field.into(), MetadataValue::Number("1".into())),
                ]
                .into(),
            ),
        ),
    );
    for error in [
        from_json_ast(&json).unwrap_err(),
        to_json_ast(&assembled).unwrap_err(),
        to_idl(&assembled).unwrap_err(),
    ] {
        assert!(error.contains(&reason), "{error}");
    }
}

#[test]
fn repeated_deprecated_enum_misses_use_each_effective_definition() {
    let doc = parse_document(concat!(
        "$version: \"2.0\"\nnamespace a\n",
        "@enum([{value: \"ok\", future: true}]) string Valid\n",
        "@enum([{value: \"ok\", name: true}]) string Malformed\n",
        "structure S {\n",
        "    a: Valid = \"missing\"\n",
        "    b: Malformed = \"missing\"\n",
        "    c: Valid = \"other\"\n",
        "    d: Malformed = \"other\"\n",
        "    e: Valid = \"ok\"\n",
        "}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    assert!(report.model.is_none());
    let kinds: Vec<_> = report.diagnostics.iter().map(|d| &d.kind).collect();
    assert!(
        matches!(
            kinds.as_slice(),
            [
                Kind::DefaultConstraint(a, _),
                Kind::DefaultConstraint(c, _),
                Kind::UnknownTraitField(..),
                Kind::InvalidTraitValue { target, .. },
            ] if a == "a#S$a" && c == "a#S$c" && target == "a#Malformed"
        ),
        "{report:?}"
    );
}

#[test_case(0; "first wire value")]
#[test_case(255; "last wire value")]
fn repeated_deprecated_enum_hits_round_trip(wire: usize) {
    use std::fmt::Write;

    let mut source = String::from("$version: \"2.0\"\nnamespace a\n@enum([\n");
    for i in 0..256 {
        writeln!(source, "{{value: \"v{i}\", name: \"V{i}\"}},").unwrap();
    }
    source.push_str("]) string T\nstructure S {\n");
    for i in 0..256 {
        writeln!(source, "m{i}: T = \"v{wire}\"").unwrap();
    }
    source.push('}');
    let assembled = model(&source);
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test]
fn distinct_member_id_ref_defaults_round_trip() {
    use std::fmt::Write;

    let mut source = String::from(
        "$version: \"2.0\"\nnamespace a\n@idRef(failWhenMissing: true) string T\nstructure S {\n",
    );
    for i in 0..256 {
        writeln!(source, "m{i}: T = \"a#S$m{i}\"").unwrap();
    }
    source.push('}');
    let assembled = model(&source);
    assembled.validate_defaults().unwrap();
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test_case("a#S$other", "", r#"shape ID "a#S$other" does not exist"#; "member belongs to another shape")]
#[test_case("smithy.api#http$missing", r#", errorMessage: "missing reference""#, "missing reference"; "missing prelude member with custom message")]
fn id_ref_default_misses_preserve_diagnostics(reference: &str, config: &str, reason: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n\
         @idRef(failWhenMissing: true{config}) string T\n\
         structure Other {{ other: String }}\n\
         structure S {{\nfirst: T = \"a#S$first\"\nsecond: T = \"{reference}\"\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d]
            if matches!(&d.kind, Kind::DefaultConstraint(id, message)
                if id == "a#S$second" && message == reason)
                && source[d.primary.span.clone()] == format!("\"{reference}\"")),
        "{report:?}"
    );
}

#[test_case("@default(\"a#Missing\") enum E { REF = \"a#Missing\"\n}", "a#E"; "enum root")]
#[test_case("enum E { REF = \"a#Missing\"\n}\nstructure S { ref: E = \"a#Missing\"\n}", "a#S$ref"; "member targeting enum")]
fn checks_enum_id_ref_defaults_at_public_boundaries(body: &str, target: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let constrained = format!("{source}\napply {target} @idRef(failWhenMissing: true)");
    let accepted = model(&format!("{constrained}\nstring Missing"));
    assert_eq!(
        from_json_ast(&to_json_ast(&accepted).unwrap()).unwrap(),
        accepted
    );
    assert_eq!(model(&to_idl(&accepted).unwrap()["a.smithy"]), accepted);

    let doc = parse_document(&constrained).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    let reason = r#"shape ID "a#Missing" does not exist"#;
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d]
            if matches!(&d.kind, Kind::DefaultConstraint(id, message)
                if id == target && message == reason)),
        "{report:?}"
    );

    let mut assembled = model(&source);
    let json = to_json_ast(&assembled).unwrap().replace(
        r#""smithy.api#default":"a#Missing""#,
        r#""smithy.api#default":"a#Missing","smithy.api#idRef":{"failWhenMissing":true}"#,
    );
    drop(assembled.traits.get_mut(target).unwrap().insert(
        "smithy.api#idRef".into(),
        MetadataValue::Object([("failWhenMissing".into(), MetadataValue::Boolean(true))].into()),
    ));
    for error in [
        from_json_ast(&json).unwrap_err(),
        to_json_ast(&assembled).unwrap_err(),
        to_idl(&assembled).unwrap_err(),
    ] {
        assert!(error.contains(reason), "{error}");
    }
}

#[test_case("@length(max: 1) @default(\"AA==\") blob B"; "decoded bytes")]
#[test_case("@length(max: 1) @default(\"🌷\") string S"; "unicode scalar")]
#[test_case("@range(min: 2) integer N\nstructure S { @range(min: 1) n: N = 1\n}"; "member supersedes target range")]
#[test_case("@idRef(failWhenMissing: true) string T\nstructure S { @idRef v: T = \"a#Missing\"\n}"; "member supersedes target idRef")]
#[test_case("@idRef(failWhenMissing: true) @default(\"smithy.api#NonEmptyString\") string T"; "idRef private prelude root")]
#[test_case("@idRef(failWhenMissing: true) @default(\"smithy.api#http$method\") string T"; "idRef prelude member")]
#[test_case("@mixin structure Base { inherited: String }\nstructure S with [Base] {}\n@idRef(failWhenMissing: true) @default(\"a#S$inherited\") string T"; "idRef inherited member")]
#[test_case("@mixin structure Base {}\nstructure Root with [Base] {}\n@idRef(selector:\"structure <-[mixin]- structure\") @default(\"a#Root\") string T"; "idRef mixin consumer")]
fn applies_effective_constraints(body: &str) {
    let assembled = model(&format!("$version: \"2.0\"\nnamespace a\n{body}"));
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test_case("x"; "shared pattern accepts repeated defaults and member override")]
#[test_case("z"; "shared pattern rejects a late default")]
fn checks_repeated_defaults_against_shared_pattern(last: &str) {
    let pattern = format!("^x$|^[{}]$", "a".repeat(128 * 1024));
    let mut source = format!(
        "$version: \"2.0\"\nnamespace a\n@pattern(\"{pattern}\") string T\nstructure S {{\n"
    );
    for i in 0..256 {
        writeln!(source, "m{i}: T = \"x\"").unwrap();
    }
    write!(
        source,
        "@pattern(\"{pattern}\") same: T = \"x\"\n@pattern(\"^y$\") other: T = \"y\"\n\
         last: T = \"{last}\"\n}}"
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    if last == "x" {
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        let assembled = report.model.unwrap();
        assert_eq!(
            from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
            assembled
        );
    } else {
        assert!(report.model.is_none());
        assert!(matches!(report.diagnostics.as_slice(), [d]
                if matches!(&d.kind, Kind::DefaultConstraint(id, reason)
                    if id == "a#S$last" && reason == &format!("does not match pattern {pattern:?}"))
                    && &source[d.primary.span.clone()] == "\"z\""));
    }
}

#[test_case("max", "1", "-Infinity", "Infinity"; "positive infinity exceeds shared maximum")]
#[test_case("min", "-1", "Infinity", "-Infinity"; "negative infinity falls below shared minimum")]
fn checks_infinite_defaults_against_shared_range(
    bound: &str,
    limit: &str,
    allowed: &str,
    rejected: &str,
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n@range({bound}: {limit}) double T\n\
         structure S {{\nfirst: T = \"{allowed}\"\nsecond: T = \"{rejected}\"\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("range", &doc)]).unwrap_err();
    let reason = format!("smithy.api#range {bound} {limit}, found {rejected}");
    assert!(error.message.contains(&reason), "{error:?}");
    assert_eq!(source[error.span], format!("\"{rejected}\""));
}

#[test_case("1", true; "exactly at quoted maximum")]
#[test_case("10000000000000001", false; "just above quoted maximum")]
fn checks_shared_large_range(fraction: &str, accepted: bool) {
    let whole = "9".repeat(2048);
    let limit = format!("{whole}.10E+0");
    let actual = format!("{whole}.{fraction}");
    let mut source = format!(
        "$version: \"2.0\"\nnamespace a\n@range(min: 1, max: \"{limit}\") bigDecimal T\nstructure S {{\n"
    );
    for index in 1..=256 {
        writeln!(source, "    v{index}: T = {index}").unwrap();
    }
    writeln!(
        source,
        "    @range(max: 0) overridden: T = -1\n    boundary: T = {actual}\n}}"
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("range", &doc)]);
    if accepted {
        assert!(report.diagnostics.is_empty(), "{report:?}");
        let assembled = report.model.unwrap();
        assert_eq!(
            from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
            assembled
        );
    } else {
        let reason = format!("smithy.api#range max {limit}, found {actual}");
        assert!(report.model.is_none());
        assert!(
            matches!(report.diagnostics.as_slice(), [d]
                if matches!(&d.kind, Kind::DefaultConstraint(id, message)
                    if id == "a#S$boundary" && message == &reason)
                    && source[d.primary.span.clone()] == actual),
            "{report:?}"
        );
    }
}

#[test_case("1e+", "3", "1000", true; "padded positive exponent at maximum")]
#[test_case("1e-", "", "1", true; "padded negative zero exponent")]
#[test_case("10e+", "999999999999999999999999999999999999999", "1e1000000000000000000000000000000000000000", true; "padded huge exponent with carry")]
#[test_case("1e-", "1000000000000000000000000000000000000000", "0.1e-999999999999999999999999999999999999999", true; "padded huge exponent with borrow")]
#[test_case("1e-", "1000000000000000000000000000000000000000", "1e-999999999999999999999999999999999999999", false; "padded huge negative exponent preserves diagnostic")]
#[test_case("1e+", "9", &format!("0.{}1e100", "0".repeat(90)), true; "offset cancels two digit width gap")]
#[test_case("1e+", "3", "1e999999999999999999999999999999999999999", false; "wide default exponent exceeds short maximum")]
fn checks_shared_range_with_padded_exponent(
    prefix: &str,
    exponent: &str,
    actual: &str,
    accepted: bool,
) {
    let limit = format!("{prefix}{}{exponent}", "0".repeat(1024));
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n@range(max: {limit}) bigDecimal T\n\
         structure S {{\nfirst: T = -1\nsecond: T = {actual}\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let result = assemble(&[("range", &doc)]);
    if accepted {
        assert!(result.is_ok(), "{result:?}");
    } else {
        let error = result.unwrap_err();
        assert!(
            error
                .message
                .contains(&format!("smithy.api#range max {limit}, found {actual}")),
            "{error:?}"
        );
        assert_eq!(source[error.span], *actual);
    }
}

#[test]
fn repeated_defaults_below_wide_exponent_range_maximum_round_trip() {
    let exponent = "9".repeat(32_000);
    let mut source = format!(
        "$version: \"2.0\"\nnamespace a\n@range(max: 1E+{exponent}) bigDecimal T\nstructure S {{\n"
    );
    for index in 1..=2000 {
        writeln!(source, "    v{index}: T = {index}").unwrap();
    }
    source.push('}');

    let assembled = model(&source);
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test_case("1", &Kind::DefaultConstraint("a#S$n".into(), "smithy.api#range min 2.00, found 1".into()); "nonzero range error wins over mismatch")]
#[test_case("-0.00", &Kind::DefaultMismatch("a#S$n".into()); "zero range warning does not hide mismatch")]
fn rejects_range_or_mismatch_at_public_boundaries(actual: &str, expected: &Kind) {
    let source = concat!(
        "$version: \"2.0\"\nnamespace a\n",
        "@range(min: \"2.00\") @default(2) bigDecimal N\n",
        "structure S { n: N = null\n}"
    );
    let invalid_source = source.replace("n: N = null", &format!("n: N = {actual}"));
    let doc = parse_document(&invalid_source).unwrap();
    let report = assemble_with_diagnostics(&[("range", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one error")
    };
    assert_eq!(&error.kind, expected);
    assert_eq!(error.severity(), Severity::Error);
    assert_eq!(invalid_source[error.primary.span.clone()], *actual);
    assert_eq!(
        error
            .related
            .as_ref()
            .map(|range| &invalid_source[range.span.clone()]),
        matches!(expected, Kind::DefaultMismatch(_)).then_some("@default(2)")
    );

    let mut assembled = model(source);
    let json = to_json_ast(&assembled).unwrap();
    let invalid = json.replace(
        "\"smithy.api#default\":null",
        &format!("\"smithy.api#default\":{actual}"),
    );
    let message = expected.to_string();
    assert_eq!(from_json_ast(&invalid).unwrap_err(), message);
    *assembled
        .traits
        .get_mut("a#S$n")
        .unwrap()
        .get_mut("smithy.api#default")
        .unwrap() = MetadataValue::Number(actual.into());
    assert_eq!(to_json_ast(&assembled).unwrap_err(), message);
    assert_eq!(to_idl(&assembled).unwrap_err(), message);
}

#[test]
fn repeated_zeros_with_wide_shared_bound_report_only_mismatches() {
    let target = format!(
        "$version: \"2.0\"\nnamespace a\n@range(max: -1E-{}1) @default(-1) bigDecimal T",
        "0".repeat(64 * 1024)
    );
    let mut members = String::from("$version: \"2.0\"\nnamespace a\nstructure S {\n");
    for i in 0..512 {
        writeln!(members, "m{i}: T = -0.00").unwrap();
    }
    members.push('}');
    let target_doc = parse_document(&target).unwrap();
    let members_doc = parse_document(&members).unwrap();
    let report = assemble_with_diagnostics(&[("target", &target_doc), ("members", &members_doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 512);
    for (i, ((offset, value), diagnostic)) in members
        .match_indices("-0.00")
        .zip(&report.diagnostics)
        .enumerate()
    {
        assert_eq!(diagnostic.kind, Kind::DefaultMismatch(format!("a#S$m{i}")));
        assert_eq!(diagnostic.severity(), Severity::Error);
        assert_eq!(diagnostic.primary.source, "members");
        assert_eq!(diagnostic.primary.span, offset..offset + value.len());
        let related = diagnostic.related.as_ref().unwrap();
        assert_eq!(related.source, "target");
        assert_eq!(&target[related.span.clone()], "@default(-1)");
    }
}

#[test_case("bad"; "unknown wire value")]
#[test_case("OK"; "constant name is not its wire value")]
fn checks_deprecated_enum_defaults_at_public_boundaries(replacement: &str) {
    let source = concat!(
        "$version: \"2.0\"\nnamespace a\n",
        "string T\napply T @enum([{value: \"ok\", name: \"OK\"}])\napply T @default(\"ok\")"
    );
    let mut assembled = model(source);
    let json = to_json_ast(&assembled).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), assembled);
    assert_eq!(model(&to_idl(&assembled).unwrap()["a.smithy"]), assembled);

    let invalid_source =
        source.replace("@default(\"ok\")", &format!("@default(\"{replacement}\")"));
    let doc = parse_document(&invalid_source).unwrap();
    let error = assemble(&[("constraints", &doc)]).unwrap_err();
    assert!(error.message.contains("smithy.api#enum"), "{error:?}");

    let invalid_json = json.replace(
        "\"smithy.api#default\":\"ok\"",
        &format!("\"smithy.api#default\":\"{replacement}\""),
    );
    assert!(
        from_json_ast(&invalid_json)
            .unwrap_err()
            .contains("smithy.api#enum")
    );
    drop(assembled.traits.get_mut("a#T").unwrap().insert(
        "smithy.api#default".into(),
        MetadataValue::String(replacement.into()),
    ));
    assert!(
        to_json_ast(&assembled)
            .unwrap_err()
            .contains("smithy.api#enum")
    );
    assert!(to_idl(&assembled).unwrap_err().contains("smithy.api#enum"));
}

#[test_case("@range(min: \"1.00E+000\") bigDecimal N\nstructure S { n: N = 0\n other: N = 1\n}", "a#S$n", "min 1.00E+000", "0", "0"; "shared target range keeps bound spelling")]
#[test_case("structure S { @range(max: -1) n: BigDecimal = -0.00\n}", "a#S$n", "max -1", "-0.00", "-0.00"; "member negative decimal zero")]
#[test_case(&format!("@default(-0.00) bigDecimal N\nstructure S {{ @range(max: -1E-{}1) n: N = -0.00\n}}", "0".repeat(1024)), "a#S$n", &format!("max -1E-{}1", "0".repeat(1024)), "-0.00", "-0.00"; "matching target default retains padded bound warning")]
#[test_case("@range(min: 1) @default(0) integer N", "a#N", "min 1", "0", "@default(0)"; "root zero")]
fn zero_range_warning_retains_model(body: &str, id: &str, limit: &str, actual: &str, span: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("range", &doc)]);
    let [warning] = report.diagnostics.as_slice() else {
        panic!("expected one warning")
    };
    assert_eq!(
        warning.kind,
        Kind::ZeroDefaultOutOfRange(
            id.into(),
            format!("smithy.api#range {limit}, found {actual}")
        )
    );
    assert_eq!(warning.severity(), Severity::Warning);
    assert_eq!(source[warning.primary.span.clone()], *span);
    assert!(warning.related.is_none());
    let assembled = report.model.unwrap();
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
    let idl = to_idl(&assembled).unwrap();
    let reloaded = parse_document(&idl["a.smithy"]).unwrap();
    assert_eq!(
        assemble_with_diagnostics(&[("a", &reloaded)])
            .model
            .unwrap(),
        assembled
    );
}

#[test_case("structure S {", "S", ""; "named structure")]
#[test_case("operation Read { input := {", "ReadInput", "}"; "inline input")]
fn preserves_default_after_retrying_member_annotation(open: &str, shape: &str, close: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace demo\n@trait document t\n{open}\n\
         /// retained\n@t(x:\"\"\"\ny\":\"\"\"\n) !\n\"\"\") value: String = \"kept\"\n}}{close}"
    );
    let assembled = model(&source);
    let traits = &assembled.traits[&format!("demo#{shape}$value")];
    assert_eq!(
        traits["demo#t"],
        MetadataValue::Object(
            [
                ("x".into(), MetadataValue::String(String::new())),
                ("\ny".into(), MetadataValue::String(") !\n".into())),
            ]
            .into()
        )
    );
    assert_eq!(
        traits["smithy.api#documentation"],
        MetadataValue::String("retained".into())
    );
    assert_eq!(
        traits["smithy.api#default"],
        MetadataValue::String("kept".into())
    );
}

#[test]
fn matches_java_blob_warning_without_losing_model() {
    let source = include_str!("../fixtures/defaults/blob.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("blob.smithy", &doc)]);
    let [warning] = report.diagnostics.as_slice() else {
        panic!("expected one warning")
    };
    assert!(matches!(warning.kind, Kind::InvalidBlobEncoding(_)));
    let prefix = &source[..warning.primary.span.start];
    let line = prefix.matches('\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap().len() + 1;
    assert_eq!(
        format!("{} DefaultTrait {line}:{column}\n", warning.severity()),
        include_str!("../fixtures/defaults/blob.txt")
    );
    let assembled = report.model.unwrap();
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test]
fn malformed_blob_with_length_warns_and_round_trips() {
    let doc =
        parse_document("$version: \"2.0\"\nnamespace a\n@length(min: 2) @default(\"AA=\") blob B")
            .unwrap();
    let report = assemble_with_diagnostics(&[("blob", &doc)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [d] if matches!(d.kind, Kind::InvalidBlobEncoding(_))),
        "{report:?}"
    );
    let assembled = report.model.unwrap();
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test_case("a: B = \"!\"\n}", "\"!\""; "member assignment")]
#[test_case("a: B }\napply S$a @default(\"!\")", "@default(\"!\")"; "external apply")]
fn reports_blob_warning_before_inherited_mismatch(body: &str, primary: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace demo\n@default(\"AA==\") blob B\nstructure S {{ {body}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("blob", &doc)]);
    assert!(report.model.is_none());
    let [warning, mismatch] = report.diagnostics.as_slice() else {
        panic!(
            "expected a warning and a mismatch: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(warning.kind, Kind::InvalidBlobEncoding("demo#S$a".into()));
    assert_eq!(warning.severity(), Severity::Warning);
    assert_eq!(mismatch.kind, Kind::DefaultMismatch("demo#S$a".into()));
    assert_eq!(mismatch.severity(), Severity::Error);
    assert_eq!(warning.primary, mismatch.primary);
    assert_eq!(&source[warning.primary.span.clone()], primary);
    assert!(warning.related.is_none());
    assert_eq!(
        &source[mismatch.related.as_ref().unwrap().span.clone()],
        "@default(\"AA==\")"
    );

    let valid = model(&source.replace("\"!\"", "null"));
    assert_eq!(
        assemble(&[("blob", &doc)]).unwrap_err().span,
        warning.primary.span
    );
    let json = to_json_ast(&valid).unwrap();
    let invalid = json.replace(
        "\"smithy.api#default\":null",
        "\"smithy.api#default\":\"!\"",
    );
    assert!(
        from_json_ast(&invalid)
            .unwrap_err()
            .contains(&mismatch.kind.to_string())
    );
}

#[test_case("a: D = Missing\n}"; "assignment")]
#[test_case("@default(Missing) a: D }"; "annotation")]
#[test_case("a: D }\napply S$a @default(Missing)"; "apply")]
fn unresolved_member_default_does_not_report_missing_override(body: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace demo\n@default(\"demo#Missing\") string D\n\
         structure S {{ {body}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("defaults", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!(
            "expected only the unresolved value: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        error.kind,
        Kind::UnknownTraitValueTarget("demo#Missing".into())
    );
    assert_eq!(&source[error.primary.span.clone()], "Missing");
}

#[test]
fn checks_effective_override_after_failed_default_application() {
    let source = "$version: \"2.0\"\nnamespace demo\n@default(\"demo#Missing\") string D\n\
                  structure S { @default(Missing) a: D = \"different\"\n}";
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("defaults", &doc)]);
    assert!(report.model.is_none());
    let [error, mismatch] = report.diagnostics.as_slice() else {
        panic!(
            "expected resolution and mismatch findings: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        error.kind,
        Kind::UnknownTraitValueTarget("demo#Missing".into())
    );
    assert_eq!(mismatch.kind, Kind::DefaultMismatch("demo#S$a".into()));
    assert_eq!(&source[mismatch.primary.span.clone()], "\"different\"");
}

#[test_case(
    r#"@pattern("^a$") string T"#, "@pattern(Allowed)", "Allowed", None;
    "unresolved member pattern masks target pattern"
)]
#[test_case(
    "@idRef(failWhenMissing: true) string T", "@idRef(errorMessage: Text)", "Text", None;
    "unresolved member idRef masks target idRef"
)]
#[test_case(
    "@idRef(failWhenMissing: true) @length(max: 1) string T",
    "@idRef(errorMessage: Text)", "Text", Some("smithy.api#length max 1, found 9");
    "unresolved member idRef retains unrelated target length"
)]
fn checks_default_constraints_after_unresolved_member_trait(
    target: &str,
    local: &str,
    unresolved: &str,
    violation: Option<&str>,
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n{target}\n\
         structure S {{ {local} n: T = \"a#Allowed\"\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    assert!(report.model.is_none());
    let mut expected = vec![(
        Kind::UnknownTraitValueTarget(format!("a#{unresolved}")),
        unresolved,
    )];
    if let Some(reason) = violation {
        expected.push((
            Kind::DefaultConstraint("a#S$n".into(), reason.into()),
            "\"a#Allowed\"",
        ));
    }
    let findings: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|d| (d.kind, &source[d.primary.span]))
        .collect();
    assert_eq!(findings, expected);
}

#[test_case("", "", &[]; "root default skips provisional inherited range")]
#[test_case("", "structure S { n: N = -1\n}", &[]; "member default skips provisional target range")]
#[test_case(
    "@range(min: 2)", "structure S { n: N = -1\n}",
    &[("a#N", "@default(-1)"), ("a#S$n", "-1")];
    "root and member defaults check range explicitly declared on target"
)]
#[test_case(
    "", "structure S { @range(min: 2) n: N = -1\n}", &[("a#S$n", "-1")];
    "member default checks explicit member range"
)]
fn checks_default_ranges_on_incomplete_target(
    local: &str,
    consumer: &str,
    violations: &[(&str, &str)],
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n@mixin @range(min: 1) integer M\n\
         {local} @default(-1) integer N with [M, Missing]\n{consumer}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    assert!(report.model.is_none());
    let mut expected = vec![(Kind::UnknownTarget("a#Missing".into()), "Missing")];
    expected.extend(violations.iter().map(|&(id, span)| {
        (
            Kind::DefaultConstraint(id.into(), "smithy.api#range min 2, found -1".into()),
            span,
        )
    }));
    let findings: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|d| (d.kind, &source[d.primary.span]))
        .collect();
    assert_eq!(findings, expected);
}

const ROOT_DEFAULT: &str = "@mixin @default(1) integer M\n\
    @range(min: 2) integer N with [PARENTS]\nstructure S { n: N }";
const MEMBER_DEFAULT: &str = "@mixin structure M { n: Integer = 1\n}\n\
    structure S with [PARENTS] { @range(min: 2) n: Integer }";

#[test_case(ROOT_DEFAULT, "Missing, M", &[
    Kind::DefaultConstraint("a#N".into(), "smithy.api#range min 2, found 1".into()),
    Kind::DefaultMismatch("a#S$n".into())
]; "later root default settles range and mismatch")]
#[test_case(ROOT_DEFAULT, "M, Missing", &[]; "earlier root default remains provisional")]
#[test_case(MEMBER_DEFAULT, "Missing, M", &[
    Kind::DefaultConstraint("a#S$n".into(), "smithy.api#range min 2, found 1".into())
]; "later member default checked against explicit range")]
#[test_case(MEMBER_DEFAULT, "M, Missing", &[]; "earlier member default remains provisional")]
fn inherited_default_precedence(template: &str, parents: &str, independent: &[Kind]) {
    let body = template.replace("PARENTS", parents);
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("defaults", &doc)]);
    assert!(report.model.is_none());
    let mut expected = vec![Kind::UnknownTarget("a#Missing".into())];
    expected.extend_from_slice(independent);
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        expected
    );
}

#[test_case(DATA, "2.0"; "assignments and apply")]
#[test_case(JAVA_IDL, "2.1"; "java idl")]
fn matches_java(source: &str, version: &str) {
    assert!(source.starts_with(&format!("$version: \"{version}\"\n")));
    let assembled = model(source);
    assert_eq!(to_json_ast(&assembled).unwrap(), JSON);
    assert_eq!(from_json_ast(JSON).unwrap(), assembled);
    assert_eq!(
        model(&to_idl(&assembled).unwrap()["example.smithy"]),
        assembled
    );
}

#[test]
fn round_trips_equal_big_decimal_defaults_with_different_scales() {
    let assembled = model(DECIMAL_SCALE);
    let root = &assembled.traits["example#Amount"]["smithy.api#default"];
    let member = &assembled.traits["example#Payment$amount"]["smithy.api#default"];
    assert_eq!(*root, MetadataValue::Number("1.0000000000000000001".into()));
    assert_eq!(
        *member,
        MetadataValue::Number("1.00000000000000000010".into())
    );
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
    assert_eq!(
        model(&to_idl(&assembled).unwrap()["example.smithy"]),
        assembled
    );
}

#[test]
fn rejects_big_decimal_default_that_differs_beyond_float_precision() {
    let different = "1.00000000000000000011";
    let source = DECIMAL_SCALE.replace("1.00000000000000000010", different);
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("decimal-scale.smithy", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(report.model.is_none());
    assert_eq!(
        error.kind,
        Kind::DefaultMismatch("example#Payment$amount".into())
    );
    assert_eq!(&source[error.primary.span.clone()], different);
    assert_eq!(
        &source[error.related.as_ref().unwrap().span.clone()],
        "@default(1.0000000000000000001)"
    );
}

#[test_case(0, "missing"; "missing inherited value")]
#[test_case(1, "4"; "disagrees with root")]
#[test_case(2, "\"3\""; "wrong scalar")]
fn matches_java_errors(index: usize, token: &str) {
    let input = include_str!("../fixtures/defaults/invalid.smithy");
    let expected = include_str!("../fixtures/defaults/invalid.txt");
    let doc = parse_document(input).unwrap();
    let report = assemble_with_diagnostics(&[("invalid.smithy", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), expected.lines().count());
    let error = &report.diagnostics[index];
    let line = input[..error.primary.span.start].matches('\n').count() + 1;
    assert_eq!(&input[error.primary.span.clone()], token);
    assert!(
        expected
            .lines()
            .nth(index)
            .unwrap()
            .starts_with(&format!("{} DefaultTrait {line}:", error.severity()))
    );
    match &error.kind {
        Kind::DefaultMismatch(_) => assert_eq!(
            &input[error.related.as_ref().unwrap().span.clone()],
            "@default(3)"
        ),
        Kind::InvalidDefaultValue(_) => assert!(error.related.is_none()),
        other => panic!("{other:?}"),
    }
}

#[test_case("value: N", "", "value"; "local member after inherited slot")]
#[test_case("", "", "S"; "inherited member falls back to shape")]
#[test_case("", "apply S$value @default(2)", "@default(2)"; "explicit application on inherited member")]
fn locates_mixed_default_mismatch(local: &str, application: &str, primary: &str) {
    let inherited = if local.is_empty() {
        "value: N"
    } else {
        "base: String"
    };
    let source = format!(
        "namespace example\n@default(1) integer N\n\
         @mixin structure M {{ {inherited} }}\nstructure S with [M] {{ {local} }}\n{application}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed-default", &doc)]);
    let diagnostic = report
        .diagnostics
        .iter()
        .find(|d| d.kind == Kind::DefaultMismatch("example#S$value".into()))
        .unwrap();
    assert!(report.model.is_none());
    assert_eq!(&source[diagnostic.primary.span.clone()], primary);
    assert_eq!(
        &source[diagnostic.related.as_ref().unwrap().span.clone()],
        "@default(1)"
    );
}

#[test_case(
    "@default(1) integer N\n@mixin structure M { x: String }\n\
     structure S with [M] { x: Integer, y: N = 2\n}",
    &Kind::MixinConflict("example#S$x".into()), "M", Some(("2", Some("@default(1)")));
    "local assignment after unrelated conflict"
)]
#[test_case(
    "@default(1) integer N with [Missing]\nstructure S { y: N }",
    &Kind::UnknownTarget("example#Missing".into()), "Missing", Some(("y", Some("@default(1)")));
    "known omission on consumer of incomplete target"
)]
#[test_case(
    "@default(1) integer N with [Missing]\nstructure S { y: N = 1\n}",
    &Kind::UnknownTarget("example#Missing".into()), "Missing", None;
    "matching defaults on consumer of incomplete target"
)]
#[test_case(
    "@default(1) integer N\nstructure S with [Missing] { y: N }\napply S$y @default(2)",
    &Kind::UnknownTarget("example#Missing".into()), "Missing", Some(("@default(2)", Some("@default(1)")));
    "applied member default on incomplete consumer"
)]
#[test_case(
    "structure S with [Missing] { y: PrimitiveInteger = 2\n}",
    &Kind::UnknownTarget("example#Missing".into()), "Missing", Some(("2", None));
    "primitive default on incomplete consumer"
)]
#[test_case(
    "@default(1) integer N\nstructure S with [Missing] { y: N }",
    &Kind::UnknownTarget("example#Missing".into()), "Missing", None;
    "omission on incomplete consumer is provisional"
)]
#[test_case(
    "@default(1) integer N\nstructure M { y: N = 1\n}\nstructure S with [M] { y: N }",
    &Kind::NotAMixin("example#M".into()), "M", None;
    "invalid parent does not make omission definitive"
)]
#[test_case(
    "@mixin @default(1) integer M\ninteger N with [M, Missing]\nstructure S { y: N = 2\n}",
    &Kind::UnknownTarget("example#Missing".into()), "Missing", None;
    "inherited target default on incomplete target is provisional"
)]
#[test_case(
    "@default(1) integer N\n@mixin(Unresolved) structure M { y: N = 1\n}\n\
     structure S with [M] { y: N }",
    &Kind::UnknownTraitValueTarget("example#Unresolved".into()), "Unresolved", None;
    "failed mixin marker does not make omission definitive"
)]
#[test_case(
    "@default(1) integer N\n@mixin structure M { y: N = 1\n}\n\
     structure S with [M] { y: N = Unresolved\n}",
    &Kind::UnknownTraitValueTarget("example#Unresolved".into()), "Unresolved", None;
    "failed member default is not a known omission"
)]
#[test_case(
    "@mixin @default(1) integer M\n@default(Unresolved) integer N with [M]\nstructure S { y: N = 2\n}",
    &Kind::UnknownTraitValueTarget("example#Unresolved".into()), "Unresolved", None;
    "failed target default does not fall back to inherited value"
)]
#[test_case(
    "@default(1) integer N\n@mixin structure M { y: N = 1\n}\n\
     structure S with [M] { y: Boolean = true\n}",
    &Kind::MixinConflict("example#S$y".into()), "M", None;
    "rejected override does not validate against inherited target"
)]
fn checks_only_known_default_mismatches(
    body: &str,
    cause: &Kind,
    cause_span: &str,
    mismatch_spans: Option<(&str, Option<&str>)>,
) {
    let source = format!("namespace example\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed-default", &doc)]);
    assert!(report.model.is_none());
    let mut findings = report.diagnostics.iter();
    let failure = findings.next().unwrap();
    assert_eq!(&failure.kind, cause);
    assert_eq!(&source[failure.primary.span.clone()], cause_span);
    if let Some((primary, related)) = mismatch_spans {
        let mismatch = findings.next().unwrap_or_else(|| panic!("{report:?}"));
        assert_eq!(mismatch.kind, Kind::DefaultMismatch("example#S$y".into()));
        assert_eq!(&source[mismatch.primary.span.clone()], primary);
        assert_eq!(
            mismatch
                .related
                .as_ref()
                .map(|range| &source[range.span.clone()]),
            related
        );
    }
    assert_eq!(findings.next(), None, "{report:?}");
}

#[test_case("String", "S"; "resolved reference")]
#[test_case("Boolean", "false"; "boolean")]
#[test_case("Long", "-9223372036854775808"; "signed boundary")]
#[test_case("BigInteger", "922337203685477580812345"; "arbitrary integer")]
#[test_case("BigDecimal", "1.25e50"; "decimal")]
#[test_case("Float", "\"NaN\""; "special float")]
#[test_case("Float", "3.4028235e38"; "maximum finite float")]
#[test_case("Double", "1.7976931348623157e308"; "maximum finite double")]
#[test_case("Double", "\"Infinity\""; "positive infinity")]
#[test_case("Double", "\"-Infinity\""; "negative infinity")]
#[test_case("Timestamp", "\"2020-01-01T00:00:00Z\""; "timestamp")]
#[test_case("Timestamp", "0.123"; "epoch")]
#[test_case("Timestamp", "\"2016-12-31T23:59:60Z\""; "actual leap second")]
#[test_case("Timestamp", "\"0001-01-01T00:00:00Z\""; "minimum timestamp string")]
#[test_case("Timestamp", "\"9999-12-31T23:59:59.999Z\""; "maximum timestamp string")]
#[test_case("Timestamp", "-62135596800"; "minimum epoch")]
#[test_case("Timestamp", "253402300799999e-3"; "maximum epoch in exponent form")]
#[test_case("Timestamp", "1e-999999999999999999999999999999999999999"; "tiny epoch with wide exponent")]
#[test_case("Blob", "\"AA==\""; "blob")]
#[test_case("Blob", "\"AA\""; "unpadded blob")]
#[test_case("Document", "{}"; "document object")]
#[test_case("L", "[]"; "empty list")]
#[test_case("M", "{}"; "empty map")]
#[test_case("PrimitiveInteger", "null"; "primitive override")]
#[test_case("PrimitiveInteger", "-0"; "numeric equality with primitive default")]
fn equivalent_to_annotation(target: &str, value: &str) {
    let header = "$version: \"2.0\"\nnamespace a\nlist L { member: String }\nmap M { key: String value: L }\nstructure S";
    let assigned = model(&format!(
        "{header} {{ field: {target}={value}, // value\r\n}}"
    ));
    let annotated = model(&format!("{header} {{ @default({value}) field: {target} }}"));
    assert_eq!(assigned, annotated);
    assert!(assigned.traits["a#S$field"].contains_key("smithy.api#default"));
    assert_eq!(
        from_json_ast(&to_json_ast(&assigned).unwrap()).unwrap(),
        assigned
    );
}

#[test_case("operation Op {}\nstructure S { field: Op = null\n}", "Op", &Kind::InvalidMemberTarget("a#Op".into()), None; "operation null override")]
#[test_case("operation Op {}\nstructure S { field: Op = 1\n}", "Op", &Kind::InvalidMemberTarget("a#Op".into()), None; "operation non-null default")]
#[test_case("structure Request {}\noperation Run { input: Request }\nstructure S { field: Request = null\n}\napply Request @input", "Request", &Kind::InvalidMemberTarget("a#Request".into()), None; "applied dedicated input")]
#[test_case("@trait integer Count\nstructure S { field: Count = false\n}", "Count", &Kind::TraitTarget("a#Count".into()), None; "trait definition")]
#[test_case("use b#Count\noperation Run { input := { field: Count\n} }", "Count", &Kind::TraitTarget("b#Count".into()), Some("b#Count"); "inline imported trait inheritance")]
#[test_case("structure S { field: smithy.api#HttpApiKeyLocations = \"HEADER\"\n}", "smithy.api#HttpApiKeyLocations", &Kind::UnknownTarget("smithy.api#HttpApiKeyLocations".into()), None; "private catalog enum")]
#[test_case("structure S { field: smithy.api#TraitDiffRule = null\n}", "smithy.api#TraitDiffRule", &Kind::UnknownTarget("smithy.api#TraitDiffRule".into()), None; "private catalog structure")]
fn rejected_member_target_reports_only_resolution(
    body: &str,
    target: &str,
    kind: &Kind,
    import: Option<&str>,
) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let library =
        parse_document("$version: \"2.0\"\nnamespace b\n@trait @default(3) integer Count").unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc), ("library", &library)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic: {:?}", report.diagnostics);
    };
    assert_eq!(&error.kind, kind);
    assert_eq!(error.primary.source, "invalid");
    assert_eq!(&source[error.primary.span.clone()], target);
    assert_eq!(
        error.related.as_ref().map(|range| {
            assert_eq!(range.source, "invalid");
            &source[range.span.clone()]
        }),
        import
    );
}

#[test]
fn checks_eligible_defaults_after_target_diagnostics_in_source_order() {
    let source = "$version: \"2.0\"\nnamespace a\n@trait integer Count\n\
                  structure S {\n z: Integer = false\n rejected: Count = false\n a: Boolean = 1\n}";
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    assert!(report.model.is_none());
    let findings: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &source[error.primary.span]))
        .collect();
    assert_eq!(
        findings,
        [
            (Kind::TraitTarget("a#Count".into()), "Count"),
            (Kind::InvalidDefaultValue("a#S$z".into()), "false"),
            (Kind::InvalidDefaultValue("a#S$a".into()), "1"),
        ]
    );
}

#[test_case("Timestamp", "\"2000-01-01T12:15:60Z\""; "misplaced leap second")]
#[test_case("Timestamp", "\"2000-01-01T23:59:60Z\""; "nonexistent leap second")]
#[test_case("Timestamp", "\"0000-01-01T00:00:00Z\""; "year zero")]
#[test_case("Timestamp", "\"2000-01-01T12:00:00.1234567891Z\""; "tenth timestamp fractional digit")]
#[test_case("Timestamp", "\"9999-12-31T23:59:59.9990000000Z\""; "excess trailing zero in timestamp at maximum")]
#[test_case("Timestamp", "\"9999-12-31T23:59:59.999000001Z\""; "string above maximum at supported precision")]
#[test_case("Timestamp", "-62135596800.0000000000000000001"; "epoch below minimum")]
#[test_case("Timestamp", "253402300799.9990000000000000001"; "epoch above maximum")]
#[test_case("Timestamp", "253402300800"; "year 10000 epoch")]
#[test_case("Timestamp", "1e999999999999999999999999999999999999999"; "epoch overflow with wide exponent")]
#[test_case("Float", "1e40"; "float overflow")]
#[test_case("Double", "1e400"; "double overflow")]
#[test_case("Double", "-1e400"; "negative double overflow")]
fn rejects_out_of_range_scalar_defaults(target: &str, value: &str) {
    let source =
        format!("$version: \"2.0\"\nnamespace a\nstructure S {{ field: {target} = {value}\n}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    assert!(report.model.is_none(), "accepted {value}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic: {:?}", report.diagnostics);
    };
    assert_eq!(error.kind, Kind::InvalidDefaultValue("a#S$field".into()));
    assert_eq!(&source[error.primary.span.clone()], value);

    let zero = model(&format!(
        "namespace a\nstructure S {{ field: {target} = 0\n}}"
    ));
    let json = to_json_ast(&zero).unwrap();
    let invalid = json.replace(
        "\"smithy.api#default\":0",
        &format!("\"smithy.api#default\":{value}"),
    );
    assert!(from_json_ast(&invalid).unwrap_err().contains("a#S$field"));
}

#[test_case("2000-01-01t12:00:00.123456789Z"; "nine fractional digits")]
#[test_case("9999-12-31T23:59:59.999000000Z"; "maximum with nine fractional digits")]
fn preserves_plain_timestamp_precision(value: &str) {
    let assembled = model(&format!(
        "$version: \"2.0\"\nnamespace a\nstructure S {{ field: Timestamp = \"{value}\"\n}}"
    ));
    assert_eq!(
        assembled.traits["a#S$field"]["smithy.api#default"],
        MetadataValue::String(value.into())
    );
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
    assert_eq!(model(&to_idl(&assembled).unwrap()["a.smithy"]), assembled);
}

#[test_case("Integer", "+1"; "integer leading plus")]
#[test_case("Integer", "01"; "integer leading zero")]
#[test_case("Timestamp", "oops"; "nonnumeric timestamp")]
#[test_case("BigDecimal", "oops"; "nonnumeric big decimal")]
#[test_case("Code", "01"; "intEnum leading zero matches variant")]
fn rejects_malformed_public_ast_default_numbers(target: &str, spelling: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\nintEnum Code {{ ONE = 1\n}}\n\
         structure S {{ field: {target} = 1\n}}"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected S");
    };
    let ShapeKind::Structure { members, .. } = &mut shape.kind else {
        panic!("expected structure S");
    };
    let default = members[0].default.as_mut().unwrap();
    let span = default.span.clone();
    default.kind = NodeKind::Number(spelling.into());

    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    assert!(report.model.is_none(), "accepted {spelling:?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic: {:?}", report.diagnostics);
    };
    assert_eq!(error.kind, Kind::InvalidDefaultValue("a#S$field".into()));
    assert_eq!(error.primary.source, "invalid");
    assert_eq!(error.primary.span, span);
    assert!(error.related.is_none());
    assert_eq!(assemble(&[("invalid", &doc)]).unwrap_err().span, span);
}

#[test_case("Integer", true; "integer malformed apply first")]
#[test_case("Integer", false; "integer malformed apply last")]
#[test_case("Code", true; "intEnum malformed apply first")]
#[test_case("Code", false; "intEnum malformed apply last")]
fn rejects_malformed_default_applied_before_or_after_equal_assignment(
    target: &str,
    apply_first: bool,
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\nintEnum Code {{ ONE = 1\n}}\n\
         structure S {{ field: {target} = 1\n}}"
    );
    let definition = parse_document(&source).unwrap();
    let application = "namespace a\napply S$field @default(1)";
    let mut applied = parse_document(application).unwrap();
    let StatementKind::Apply { traits, .. } = &mut applied.statements.last_mut().unwrap().kind
    else {
        panic!("expected apply");
    };
    traits[0].value.as_mut().unwrap().kind = NodeKind::Number("01".into());
    let mut files = [("apply", &applied), ("definition", &definition)];
    if !apply_first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!(
            "expected one malformed application: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(error.kind, Kind::InvalidDefaultValue("a#S$field".into()));
    assert_eq!(error.primary.source, "apply");
    assert_eq!(&application[error.primary.span.clone()], "@default(1)");
    assert!(error.related.is_none());
}

#[test_case(false; "malformed assignment with equal annotation")]
#[test_case(true; "malformed annotation with mismatching assignment")]
fn validates_both_default_applications_on_one_member(malformed_annotation: bool) {
    let source = "$version: \"2.0\"\nnamespace a\n@default(0) integer Count\n\
                  structure S { @default(1) field: Count = 1\n}";
    let mut doc = parse_document(source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected S");
    };
    let ShapeKind::Structure { members, .. } = &mut shape.kind else {
        panic!("expected structure S");
    };
    let field = &mut members[0];
    let expected = if malformed_annotation {
        field.annotations.traits[0].value.as_mut().unwrap().kind = NodeKind::Number("01".into());
        ["@default(1)", "1"]
    } else {
        field.default.as_mut().unwrap().kind = NodeKind::Number("01".into());
        ["1", "@default(1)"]
    };
    let report = assemble_with_diagnostics(&[("definition", &doc)]);
    assert!(report.model.is_none());
    let [invalid, mismatch] = report.diagnostics.as_slice() else {
        panic!(
            "expected a malformed application and mismatch: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(invalid.kind, Kind::InvalidDefaultValue("a#S$field".into()));
    assert_eq!(mismatch.kind, Kind::DefaultMismatch("a#S$field".into()));
    assert_eq!(&source[invalid.primary.span.clone()], expected[0]);
    assert_eq!(&source[mismatch.primary.span.clone()], expected[1]);
}

#[test_case("enum E { MISSING = Missing\n}", "\"a#Missing\"", false; "unresolved string assignment")]
#[test_case("enum E { @enumValue(Missing) MISSING }", "false", true; "unresolved string annotation with wrong type")]
#[test_case("intEnum E { MISSING = Missing\n}", "1", false; "unresolved integer assignment")]
#[test_case("intEnum E { MISSING }\napply E$MISSING @enumValue(Missing)", "1.0", true; "unresolved integer apply with decimal default")]
#[test_case("enum E { MISSING = Missing\n}\napply E$MISSING @enumValue(\"different\")", "\"a#Missing\"", true; "resolved replacement restores membership check")]
fn checks_only_provable_enum_default_errors(definition: &str, default: &str, invalid: bool) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n{definition}\nstructure S {{ field: E = {default}\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("definition", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(invalid),
        "{:?}",
        report.diagnostics
    );
    let unresolved = &report.diagnostics[0];
    assert_eq!(
        unresolved.kind,
        Kind::UnknownTraitValueTarget("a#Missing".into())
    );
    assert_eq!(&source[unresolved.primary.span.clone()], "Missing");
    if invalid {
        let error = &report.diagnostics[1];
        assert_eq!(error.kind, Kind::InvalidDefaultValue("a#S$field".into()));
        assert_eq!(&source[error.primary.span.clone()], default);
    }
}

#[test_case(true; "enum applications first")]
#[test_case(false; "enum applications last")]
fn unresolved_enum_value_does_not_invalidate_root_or_inline_default(apply_first: bool) {
    let definition = parse_document(
        "$version: \"2.0\"\nnamespace a\n@default(\"a#Missing\") enum E { MISSING }\n\
         operation Run { input := { field: E = \"a#Missing\"\n} }",
    )
    .unwrap();
    let application = "namespace a\napply E$MISSING @enumValue(Missing)";
    let applied = parse_document(application).unwrap();
    let mut files = [("apply", &applied), ("definition", &definition)];
    if !apply_first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!(
            "expected only the unresolved value: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        error.kind,
        Kind::UnknownTraitValueTarget("a#Missing".into())
    );
    assert_eq!(error.primary.source, "apply");
    assert_eq!(&application[error.primary.span.clone()], "Missing");
}

#[test_case("intEnum E { A }", "A", "signed 32-bit integer", "1", false; "missing intEnum value")]
#[test_case("intEnum E { A }", "A", "signed 32-bit integer", "\"1\"", true; "missing intEnum value with wrong default type")]
#[test_case("enum E { @enumValue(1) A }", "@enumValue(1)", "nonempty string", "\"a\"", false; "wrong string enum value type")]
#[test_case("enum E { A = \"\"\n}", "\"\"", "nonempty string", "\"a\"", false; "empty enum wire value")]
#[test_case("enum E { A }\napply E$A @enumValue(1)", "@enumValue(1)", "nonempty string", "false", true; "invalid applied enum value with wrong default type")]
#[test_case("intEnum E { A = false\n}\napply E$A @enumValue(1)", "false", "signed 32-bit integer", "2", true; "replacement restores membership")]
fn checks_enum_defaults_after_effective_value_error(
    definition: &str,
    span: &str,
    expected: &'static str,
    default: &str,
    invalid: bool,
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n@default({default})\n{definition}\n\
         operation Run {{ input := {{ field: E = {default}\n}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("definition", &doc)]);
    assert!(report.model.is_none());
    let findings: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &source[error.primary.span]))
        .collect();
    let mut expected = vec![(Kind::InvalidEnumValue("a#E$A".into(), expected), span)];
    if invalid {
        expected.extend([
            (
                Kind::InvalidDefaultValue("a#E".into()),
                source.lines().nth(2).unwrap(),
            ),
            (
                Kind::InvalidDefaultValue("a#RunInput$field".into()),
                default,
            ),
        ]);
    }
    assert_eq!(findings, expected);
}

#[test]
fn checks_enum_membership_after_duplicate_wire_value() {
    let doc = parse_document(
        "$version: \"2.0\"\nnamespace a\nintEnum E { A = 1\n B = 1\n}\n\
         structure S { field: E = 2\n}",
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("definition", &doc)]);
    assert!(report.model.is_none());
    let kinds: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| error.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::DuplicateEnumValue("a#E$B".into()),
            Kind::InvalidDefaultValue("a#S$field".into()),
        ]
    );
}

#[test_case("A B = Missing\n", "\"missing\"", Kind::InvalidDefaultValue("a#RunInput$field".into()), "\"missing\""; "rejected duplicate cannot hide an invalid default")]
#[test_case("A = Missing\nB = \"replacement\"\n", "\"replacement\"", Kind::UnknownTraitValueTarget("a#Missing".into()), "Missing"; "rejected duplicate cannot complete an enum")]
fn inline_default_uses_only_first_enum_member(
    members: &str,
    default: &str,
    expected: Kind,
    token: &str,
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\nenum E {{ {members}}}\n\
         operation Run {{ input := {{ field: E = {default}\n}} }}"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected enum shape");
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum members");
    };
    members[1].name.value = "A".into();

    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none());
    let collision = (
        Kind::MemberCaseConflict("a#E$A".into(), "a#E$A".into()),
        "B",
    );
    let finding = (expected, token);
    let expected = if matches!(finding.0, Kind::UnknownTraitValueTarget(_)) {
        [finding, collision]
    } else {
        [collision, finding]
    };
    let actual: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &source[error.primary.span]))
        .collect();
    assert_eq!(actual, expected);
}

#[test_case("1", "b: Boolean = false\n", false; "duplicate assignment does not conflict or change target")]
#[test_case("false", "b: Integer", true; "duplicate does not repeat first members invalid default")]
#[test_case("1", "@default(false) b: Boolean", false; "duplicate annotation does not conflict")]
fn structure_default_uses_only_first_member(first: &str, second: &str, invalid: bool) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\nstructure S {{ a: Integer = {first}\n{second}\n}}"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected structure");
    };
    let ShapeKind::Structure { members, .. } = &mut shape.kind else {
        panic!("expected structure members");
    };
    members[1].name.value = "a".into();

    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &source[error.primary.span]))
        .collect();
    let mut expected = vec![(
        Kind::MemberCaseConflict("a#S$a".into(), "a#S$a".into()),
        "b",
    )];
    if invalid {
        expected.push((Kind::InvalidDefaultValue("a#S$a".into()), first));
    }
    assert_eq!(actual, expected);
}

#[test_case("enum E { A }", None; "inferred enum value")]
#[test_case("intEnum E { A = false\n}", Some("false"); "invalid explicit intEnum value")]
fn rejects_public_ast_default_on_enum_member(body: &str, invalid_value: Option<&str>) {
    let header = "$version: \"2.0\"\nmetadata token = \"A\"";
    let source = format!("{header}\nnamespace a\n{body}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[3].kind else {
        panic!("expected enum");
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum members");
    };
    members[0].default = Some(Node {
        kind: NodeKind::String("A".into()),
        span: header.len() - 3..header.len(),
    });
    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &source[error.primary.span]))
        .collect();
    let mut expected = vec![(Kind::InvalidDefaultTarget("a#E$A".into()), "\"A\"")];
    if let Some(span) = invalid_value {
        expected.push((
            Kind::InvalidEnumValue("a#E$A".into(), "signed 32-bit integer"),
            span,
        ));
    }
    assert_eq!(actual, expected);
}

#[test_case("list A { member: String }", NodeKind::Null; "list with null assignment")]
#[test_case("map A { key: String value: String }", NodeKind::Number("01".into()); "map with malformed assignment")]
#[test_case("union A { variant: String }", NodeKind::ShapeId("Missing".into()); "union with unresolved assignment")]
fn rejects_public_ast_default_before_resolving_value(body: &str, kind: NodeKind) {
    let header = "$version: \"2.0\"\nmetadata token = null";
    let source = format!("{header}\nnamespace a\n{body}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[3].kind else {
        panic!("expected aggregate");
    };
    let (ShapeKind::List { members, .. }
    | ShapeKind::Map { members, .. }
    | ShapeKind::Union { members, .. }) = &mut shape.kind
    else {
        panic!("expected list, map or union");
    };
    let member = &mut members[0];
    let id = format!("a#A${}", member.name.value);
    let span = header.len() - "null".len()..header.len();
    member.default = Some(Node {
        kind,
        span: span.clone(),
    });

    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(error.kind, Kind::InvalidDefaultTarget(id));
    assert_eq!(error.primary.source, "edited");
    assert_eq!(error.primary.span, span);
    assert!(error.related.is_none());
}

#[test_case(Some(MetadataValue::Number("1".into())), Kind::InvalidEnumValue("a#E$A".into(), "nonempty string"); "wrong enum wire type")]
#[test_case(None, Kind::InvalidEnumValue("a#E$A".into(), "nonempty string"); "missing enum wire value")]
#[test_case(Some(MetadataValue::String("b".into())), Kind::DuplicateEnumValue("a#E$B".into()); "duplicate enum wire value")]
#[test_case(Some(MetadataValue::String("different".into())), Kind::InvalidDefaultValue("a#S$field".into()); "valid enum with absent default wire value")]
fn validates_enum_values_before_public_model_defaults(wire: Option<MetadataValue>, expected: Kind) {
    let mut assembled = model(
        "$version: \"2.0\"\nnamespace a\nenum E { A = \"a\"\n B = \"b\"\n}\n\
         structure S { field: E = \"a\"\n}",
    );
    assert_eq!(assembled.validate_defaults(), Ok(()));
    let traits = assembled.traits.get_mut("a#E$A").unwrap();
    if let Some(value) = wire {
        assert!(traits.insert(ENUM_VALUE.into(), value).is_some());
    } else {
        assert!(traits.remove(ENUM_VALUE).is_some());
    }
    assert_eq!(assembled.validate_aggregates(), Ok(()));
    assert_eq!(
        assembled
            .validate_enum_values()
            .and_then(|enums| enums.validate_defaults()),
        Err(expected.clone())
    );
    assert_eq!(assembled.validate_defaults(), Err(expected));
}

#[test_case("structure S { field: Byte = 128\n}"; "byte overflow")]
#[test_case("structure S { field: Short = -32769\n}"; "short underflow")]
#[test_case("structure S { field: Integer = 1.0\n}"; "decimal integer")]
#[test_case("structure S { field: Long = 9223372036854775808\n}"; "long overflow")]
#[test_case("structure S { field: BigInteger = 1e3\n}"; "exponent integer")]
#[test_case("structure S { field: Double = \"1\"\n}"; "quoted number")]
#[test_case("structure S { field: Timestamp = \"bad\"\n}"; "timestamp")]
#[test_case("structure S { field: Timestamp = \"2020-01-01T00:00:00+01:00\"\n}"; "timestamp offset")]
#[test_case("@default(\"2020-01-01T00:00:00z\") timestamp S"; "timestamp lowercase utc")]
#[test_case("@default(\"2020-01-01 00:00:00Z\") timestamp S"; "timestamp space separator")]
#[test_case("@default(\"2000-01-01T12:00:00.1234567891Z\") timestamp T"; "overprecision on root timestamp")]
#[test_case("timestamp T\noperation Run { output := { value: T } }\napply RunOutput$value @default(\"2000-01-01T12:00:00.1234567891Z\")"; "overprecision on applied timestamp response")]
#[test_case("structure S { field: Document = [1]\n}"; "nonempty document")]
#[test_case("@default(null) string A"; "null root")]
#[test_case("@default([1]) list L { member: Integer }"; "nonempty list")]
#[test_case("@default({x: 1}) map M { key: String value: Integer }"; "nonempty map")]
#[test_case("structure S { field: PrimitiveByte }"; "primitive omitted")]
#[test_case("structure S { field: PrimitiveBoolean = true\n}"; "primitive mismatch")]
#[test_case("@default({}) structure S {}"; "structure root")]
#[test_case("structure S { field: S = null\n}"; "structure target")]
#[test_case("union U { a: String }\nstructure S { field: U = null\n}"; "union target")]
#[test_case("list L { @default(null) member: String }"; "list member")]
#[test_case("map M { key: String @default(1) value: Integer }"; "map member")]
#[test_case("union U { a: String }\napply U$a @default(null)"; "union apply")]
#[test_case("@default(\"A\") enum E { A = \"abc\"\n}"; "enum variant name is not its value")]
#[test_case("@default(3) intEnum E { A = 2\n}"; "unknown root intEnum value")]
#[test_case("enum E { @default(\"A\") A }"; "enum member")]
#[test_case("@default(null) operation Read {}"; "operation root")]
#[test_case("intEnum E { A = 2\n}\noperation Run { output := { value: E = 2.0\n} }"; "decimal intEnum response")]
#[test_case("enum E { A }\noperation Run { input := { value: E = \"B\"\n} }"; "unknown enum request")]
#[test_case("@default(\"A\") enum E { A }\noperation Run { input := { value: E } }"; "missing inline override")]
#[test_case("operation Run { output := { value: Integer } }\napply RunOutput$value @default(false)"; "incompatible applied response")]
fn rejects_invalid_defaults(body: &str) {
    let doc = parse_document(&format!("$version: \"2.0\"\nnamespace a\n{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
    assert!(matches!(
        report.diagnostics[0].kind,
        Kind::InvalidDefaultTarget(_) | Kind::InvalidDefaultValue(_) | Kind::DefaultMismatch(_)
    ));
}

#[test_case("input", "Request"; "custom request suffix")]
#[test_case("output", "Response"; "custom response suffix")]
fn checks_effective_enum_values_after_apply(role: &str, suffix: &str) {
    let source = format!(
        "$version: \"2.0\"\n$operationInputSuffix: \"Request\"\n$operationOutputSuffix: \"Response\"\n\
         namespace a\noperation Run {{ {role} := {{ state: State = \"ready\"\n code: Code = 0\n }} }}\n\
         @default(\"ready\") enum State {{ READY }}\n@default(0) intEnum Code {{ ZERO = -0\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let apps =
        parse_document("$version: \"2.0\"\nnamespace a\napply State$READY @enumValue(\"ready\")")
            .unwrap();
    let assembled = assemble(&[("io", &doc), ("apply", &apps)]).unwrap();
    assert_eq!(
        assembled.traits[&format!("a#Run{suffix}$state")]["smithy.api#default"],
        MetadataValue::String("ready".into())
    );
    assert_eq!(model(&to_idl(&assembled).unwrap()["a.smithy"]), assembled);
}

#[test_case("+1", false; "leading plus")]
#[test_case("01", false; "leading zero")]
#[test_case("-00", false; "negative leading zero")]
#[test_case("1.0", false; "decimal")]
#[test_case("1e0", false; "exponent")]
#[test_case("-2147483649", false; "underflow")]
#[test_case("2147483648", false; "overflow")]
#[test_case("2", false; "undeclared value")]
#[test_case("-2147483648", true; "minimum")]
#[test_case("2147483647", true; "maximum")]
#[test_case("-0", true; "signed zero")]
fn validates_constructed_int_enum_default(number: &str, valid: bool) {
    let mut assembled = model(
        "namespace a\n@default(1) intEnum Code {\n\
         MIN = -2147483648\n ZERO = 0\n ONE = 1\n MAX = 2147483647\n}",
    );
    *assembled
        .traits
        .get_mut("a#Code")
        .unwrap()
        .get_mut("smithy.api#default")
        .unwrap() = MetadataValue::Number(number.into());
    let expected = if valid {
        Ok(())
    } else {
        Err(Kind::InvalidDefaultValue("a#Code".into()))
    };
    assert_eq!(assembled.validate_defaults(), expected);
}

#[test_case("-0", true; "signed zero matches the first wire value")]
#[test_case("1023", true; "last wire value matches across many members")]
#[test_case("1024", false; "absent wire value is rejected at every boundary")]
fn checks_large_enum_defaults_across_interchange(default: &str, valid: bool) {
    let mut source = String::from("$version: \"2.0\"\nnamespace a\nintEnum Code {\n");
    for value in 0..1024 {
        writeln!(source, "    CODE_{value} = {value}").unwrap();
    }
    source.push_str("}\nstructure S {\n");
    for member in 0..1024 {
        writeln!(source, "    v{member}: Code = 1023").unwrap();
    }
    source.push('}');
    let mut assembled = model(&source);
    let json = to_json_ast(&assembled).unwrap().replacen(
        "\"smithy.api#default\":1023",
        &format!("\"smithy.api#default\":{default}"),
        1,
    );
    let changed = source.replacen("v0: Code = 1023", &format!("v0: Code = {default}"), 1);
    let doc = parse_document(&changed).unwrap();
    let report = assemble_with_diagnostics(&[("generated", &doc)]);
    let id = "a#S$v0";
    *assembled
        .traits
        .get_mut(id)
        .unwrap()
        .get_mut("smithy.api#default")
        .unwrap() = MetadataValue::Number(default.into());

    if valid {
        assert_eq!(report.model.unwrap(), assembled);
        assert_eq!(from_json_ast(&json).unwrap(), assembled);
        assert_eq!(model(&to_idl(&assembled).unwrap()["a.smithy"]), assembled);
        assert_eq!(assembled.validate_defaults(), Ok(()));
    } else {
        let error = Kind::InvalidDefaultValue(id.into());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one default diagnostic: {:?}", report.diagnostics);
        };
        assert_eq!(diagnostic.kind, error);
        assert_eq!(&changed[diagnostic.primary.span.clone()], default);
        assert_eq!(assembled.validate_defaults(), Err(error.clone()));
        let message = error.to_string();
        assert!(from_json_ast(&json).unwrap_err().contains(&message));
        assert!(to_json_ast(&assembled).unwrap_err().contains(&message));
        assert!(to_idl(&assembled).unwrap_err().contains(&message));
    }
}

#[test_case("list L { member: String = null\n}", "="; "list assignment")]
#[test_case("map M { key: String = null\n value: String }", "="; "map assignment")]
#[test_case("union U { a: String = null\n}", "="; "union assignment")]
#[test_case("structure S { a: String = null }", "}"; "required line break")]
#[test_case("structure S { a: String =\n}", "\n"; "missing node")]
#[test_case("structure S { a: Blob = #hex \"ff\"\n}", "#"; "tagged default requires 2.1")]
fn rejects_syntax(body: &str, token: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(&source[error.span], token);
}

#[test_case("1.00"; "equal decimal")]
#[test_case("null"; "explicit null")]
fn merges_cross_file_applications(value: &str) {
    let root =
        parse_document("$version: \"2.0\"\nnamespace a\ndouble D\napply D @default(1.0)").unwrap();
    let input = format!(
        "$version: \"2.0\"\nnamespace b\nuse a#D\nstructure S {{ @default({value}) a: D = {value}\n}}"
    );
    let doc = parse_document(&input).unwrap();
    let assembled = assemble(&[("member", &doc), ("root", &root)]).unwrap();
    let actual = &assembled.traits["b#S$a"]["smithy.api#default"];
    assert_eq!(*actual == MetadataValue::Null, value == "null");
}

// Java 4a9450b5 reports only the range conflict in either input order.
#[test_case(2, 1; "target rejects first")]
#[test_case(1, 2; "target accepts first")]
fn conflicting_range_skips_shape_and_member_defaults(inline: u8, applied: u8) {
    let body = format!(
        "@range(min: {inline}) @default(1) integer N\n\
         structure S {{ n: N = 1\n}}\napply N @range(min: {applied})"
    );
    assert_only_conflict(&body, "a#N", "smithy.api#range");
}

#[test_case(2, 1; "member rejects first")]
#[test_case(1, 2; "member accepts first")]
fn conflicting_range_on_member_masks_target_range(inline: u8, applied: u8) {
    let body = format!(
        "@range(min: 3) integer N\n\
         structure S {{ @range(min: {inline}) n: N = 1\n}}\napply S$n @range(min: {applied})"
    );
    assert_only_conflict(&body, "a#S$n", "smithy.api#range");
}

#[test_case(1, 2; "invalid first")]
#[test_case(2, 1; "invalid last")]
#[test_case(0, 2; "zero first")]
#[test_case(2, 0; "zero last")]
fn disputed_root_default_skips_range_and_inheritance(inline: u8, applied: u8) {
    let body = format!(
        "@range(min: 2) @default({inline}) integer N\n\
         structure S {{ missing: N\n explicit: N = 3\n}}\napply N @default({applied})"
    );
    assert_only_conflict(&body, "a#N", "smithy.api#default");
}

#[test_case(1, 2, ""; "invalid first")]
#[test_case(2, 1, ""; "invalid last")]
#[test_case(0, 2, ""; "zero first")]
#[test_case(2, 0, ""; "zero last")]
#[test_case(3, 2, "@default(2)"; "mismatch first")]
#[test_case(2, 3, "@default(2)"; "mismatch last")]
fn disputed_member_default_skips_range_and_inheritance(inline: u8, applied: u8, root: &str) {
    let body = format!(
        "@range(min: 2) {root} integer N\n\
         structure S {{ n: N = {inline}\n}}\napply S$n @default({applied})"
    );
    assert_only_conflict(&body, "a#S$n", "smithy.api#default");
}

#[test_case("@mixin @default(\"!\") blob M\napply M @default(\"YQ==\")\nblob B with [M]\nstructure S { b: B }", "a#M"; "inherited root blob warning")]
#[test_case("@mixin structure M { b: Blob = \"!\"\n}\napply M$b @default(\"YQ==\")\nstructure S with [M] {}", "a#M$b"; "inherited member blob warning")]
fn disputed_mixin_default_skips_dependent_checks(body: &str, target: &str) {
    assert_only_conflict(body, target, "smithy.api#default");
}

const LOCAL_DEFAULT: &str = "(localTraits: [default])";

#[test_case("", LOCAL_DEFAULT, "M"; "export first")]
#[test_case(LOCAL_DEFAULT, "", "M"; "exclusion first")]
#[test_case("", LOCAL_DEFAULT, "Base, M"; "uncertain export after known default")]
#[test_case(LOCAL_DEFAULT, "", "Base, M"; "uncertain exclusion after known default")]
#[test_case("", LOCAL_DEFAULT, "Mid"; "transitive export")]
#[test_case(LOCAL_DEFAULT, "", "Mid"; "transitive exclusion")]
fn disputed_default_export_skips_dependent_checks(first: &str, second: &str, parents: &str) {
    let body = format!(
        "@mixin{first} @default(0) integer M\napply M @mixin{second}\n\
         @mixin @default(1) integer Base\n@mixin integer Mid with [M]\n\
         @range(min: 2) integer N with [{parents}]\nstructure S {{ n: N }}"
    );
    assert_only_conflict(&body, "a#M", "smithy.api#mixin");
}

#[test_case("", "M, Base"; "later parent")]
#[test_case("@default(2)", "M"; "local override")]
fn settled_default_after_disputed_export(local: &str, parents: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n@mixin @default(0) integer M\n\
         apply M @mixin{LOCAL_DEFAULT}\n@mixin @default(2) integer Base\n\
         {local} integer N with [{parents}]\nstructure S {{ n: N }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("conflict", &doc)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [conflict, mismatch]
            if matches!(conflict.kind, Kind::TraitConflict { .. })
                && mismatch.kind == Kind::DefaultMismatch("a#S$n".into())),
        "{report:?}"
    );
}

fn assert_only_conflict(body: &str, expected_target: &str, expected_trait: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("conflict", &doc)]);
    assert!(report.model.is_none());
    assert!(
        matches!(report.diagnostics.as_slice(), [d]
            if matches!(&d.kind, Kind::TraitConflict { target, trait_id }
                if target == expected_target && trait_id == expected_trait)),
        "{report:?}"
    );
}

#[test_case(2, 3; "smaller first")]
#[test_case(3, 2; "larger first")]
fn disputed_root_default_preserves_member_range_check(inline: u8, applied: u8) {
    let source = format!(
        "$version: \"2.0\"\nnamespace a\n@range(min: 2) @default({inline}) integer N\n\
         structure S {{ n: N = 1\n}}\napply N @default({applied})"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("conflict", &doc)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [conflict, error]
            if matches!(conflict.kind, Kind::TraitConflict { .. })
                && matches!(&error.kind, Kind::DefaultConstraint(id, _) if id == "a#S$n")),
        "{report:?}"
    );
}

#[test]
fn conflicting_length_preserves_independent_pattern_check() {
    let doc = parse_document(
        r#"$version: "2.0"
namespace a
@pattern("^B") string T
structure S {
    @length(min: 2) v: T = "A"
}
apply S$v @length(min: 1)"#,
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("conflict", &doc)]);
    assert!(report.model.is_none());
    let kinds: Vec<_> = report.diagnostics.iter().map(|d| &d.kind).collect();
    assert!(
        matches!(kinds.as_slice(),
            [Kind::TraitConflict { target, trait_id }, Kind::DefaultConstraint(id, reason)]
            if target == "a#S$v" && trait_id == "smithy.api#length"
                && id == "a#S$v" && reason == "does not match pattern \"^B\""),
        "{report:?}"
    );
}

#[test_case("@default(2) a: Integer = 1\n}"; "annotation")]
#[test_case("a: Integer = 1\n}\napply S$a @default(null)"; "apply")]
fn reports_both_conflicting_applications(body: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\nstructure S {{ {body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("conflict", &doc)]);
    let error = &report.diagnostics[0];
    assert!(
        matches!(&error.kind, Kind::TraitConflict { target, trait_id } if target == "a#S$a" && trait_id == "smithy.api#default")
    );
    assert!(error.related.is_some());
    assert!(report.model.is_none());
}

#[test_case("3", "4"; "mismatched inherited value")]
#[test_case("true", "\"true\""; "boolean type")]
#[test_case("\"fast\"", "\"QUICK\""; "string enum root")]
#[test_case("1", "2"; "intEnum response")]
fn validates_json_defaults(original: &str, replacement: &str) {
    let invalid = JSON.replacen(
        &format!("\"smithy.api#default\":{original}"),
        &format!("\"smithy.api#default\":{replacement}"),
        1,
    );
    assert!(from_json_ast(&invalid).unwrap_err().contains("default"));
}
