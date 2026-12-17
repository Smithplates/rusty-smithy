//! Smithy 2.0 defaults through the public parser, assembler and interchange APIs.

use std::fmt::Write;

use rusty_smithy_ast::{NodeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, MetadataValue, Model, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const DATA: &str = include_str!("../fixtures/defaults/data.smithy");
const JSON: &str = include_str!("../fixtures/defaults/expected/model.json");
const JAVA_IDL: &str = include_str!("../fixtures/defaults/expected/idl/example.smithy");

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

#[test_case("max", "1E+", true; "ordinary defaults below huge positive power")]
#[test_case("min", "1E-", true; "ordinary defaults above huge negative power")]
#[test_case("min", "1E+", false; "huge positive power reported verbatim")]
#[test_case("max", "-1E+", false; "negative mantissa reverses huge power ordering")]
fn checks_shared_range_with_wide_exponent(bound: &str, prefix: &str, accepted: bool) {
    let limit = format!("{prefix}{}", "9".repeat(32_000));
    let mut source = format!(
        "$version: \"2.0\"\nnamespace a\n@range({bound}: {limit}) bigDecimal T\nstructure S {{\n"
    );
    let sign = if prefix.starts_with('-') { "-" } else { "" };
    let count = if accepted { 2000 } else { 1 };
    for index in 1..=count {
        writeln!(source, "    v{index}: T = {sign}{index}").unwrap();
    }
    source.push('}');

    if accepted {
        let assembled = model(&source);
        assert_eq!(
            from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
            assembled
        );
    } else {
        let doc = parse_document(&source).unwrap();
        let error = assemble(&[("range", &doc)]).unwrap_err();
        let actual = format!("{sign}1");
        let reason = format!("smithy.api#range {bound} {limit}, found {actual}");
        assert!(error.message.contains(&reason), "{error:?}");
        assert_eq!(source[error.span], actual);
    }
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
    assert_eq!(error.severity(), rusty_smithy_interpreter::Severity::Error);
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
        assert_eq!(
            diagnostic.severity(),
            rusty_smithy_interpreter::Severity::Error
        );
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
    assert_eq!(
        warning.severity(),
        rusty_smithy_interpreter::Severity::Warning
    );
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

#[test_case(DATA; "assignments and apply")]
#[test_case(&JAVA_IDL.replacen("\"2.1\"", "\"2.0\"", 1); "java idl with fixture header adaptation")]
fn matches_java(source: &str) {
    let assembled = model(source);
    assert_eq!(to_json_ast(&assembled).unwrap(), JSON);
    assert_eq!(from_json_ast(JSON).unwrap(), assembled);
    assert_eq!(
        model(&to_idl(&assembled).unwrap()["example.smithy"]),
        assembled
    );
}

#[test_case("2020-01-01T23:59:60Z"; "unrecorded leap second")]
#[test_case("2020-01-01t23:59:60Z"; "lowercase separator")]
fn preserves_timestamp_default_interchange(timestamp: &str) {
    let assembled = model(&format!(
        "namespace example\n@default(\"{timestamp}\") timestamp S"
    ));
    assert_eq!(
        assembled.traits["example#S"]["smithy.api#default"],
        MetadataValue::String(timestamp.into())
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

#[test_case("String", "S"; "resolved reference")]
#[test_case("Boolean", "false"; "boolean")]
#[test_case("Long", "-9223372036854775808"; "signed boundary")]
#[test_case("BigInteger", "922337203685477580812345"; "arbitrary integer")]
#[test_case("BigDecimal", "1.25e50"; "decimal")]
#[test_case("Float", "\"NaN\""; "special float")]
#[test_case("Timestamp", "\"2020-01-01T00:00:00Z\""; "timestamp")]
#[test_case("Timestamp", "0.123"; "epoch")]
#[test_case("Blob", "\"AA==\""; "blob")]
#[test_case("Blob", "\"AA\""; "unpadded blob")]
#[test_case("Document", "{}"; "document object")]
#[test_case("L", "[]"; "empty list")]
#[test_case("M", "{}"; "empty map")]
#[test_case("PrimitiveInteger", "null"; "primitive override")]
fn equivalent_to_annotation(target: &str, value: &str) {
    let header = "$version: \"2.0\"\nnamespace a\nlist L { member: String }\nmap M { key: String value: L }\nstructure S";
    let assigned = model(&format!(
        "{header} {{ field: {target}={value}, // value\r\n}}"
    ));
    let annotated = model(&format!("{header} {{ @default({value}) field: {target} }}"));
    assert_eq!(assigned, annotated);
    assert!(assigned.traits["a#S$field"].contains_key("smithy.api#default"));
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

#[test_case("list L { member: String = null\n}", "="; "list assignment")]
#[test_case("map M { key: String = null\n value: String }", "="; "map assignment")]
#[test_case("union U { a: String = null\n}", "="; "union assignment")]
#[test_case("structure S { a: String = null }", "}"; "required line break")]
#[test_case("structure S { a: String =\n}", "\n"; "missing node")]
#[test_case("structure S { a: Blob = #hex \"ff\"\n}", "#"; "preview syntax gated")]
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
