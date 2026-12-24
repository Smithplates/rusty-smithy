//! File-local control syntax and pinned Java 2.0 observations (fixtures/controls).

use rusty_smithy_ast::{NodeKind, SimpleType, StatementKind, Version};
use rusty_smithy_interpreter::{ResolvedMember, ResolvedShape, assemble};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

const OVERRIDES: &str = include_str!("../../fixtures/controls/overrides.smithy");
const DEFAULTS: &str = include_str!("../../fixtures/controls/defaults.smithy");

#[test]
fn preserves_order_decoded_keys_and_node_spans() {
    let doc = parse_document(OVERRIDES).unwrap();
    let [input, version, future, output, ..] = doc.statements.as_slice() else {
        panic!("missing controls");
    };
    let StatementKind::Control { key, value } = &input.kind else {
        panic!("expected input suffix");
    };
    assert_eq!(key.value, "operationInputSuffix");
    assert_eq!(
        &OVERRIDES[key.span.clone()],
        r#""operation\u0049nputSuffix""#
    );
    assert_eq!(&OVERRIDES[value.span.clone()], "\"Request\"");
    assert!(matches!(version.kind, StatementKind::Version(_)));
    let StatementKind::Control { key, value } = &future.kind else {
        panic!("missing unknown control");
    };
    assert_eq!(key.value, "future");
    assert_eq!(
        &OVERRIDES[future.span.clone()],
        "$future: {nested: [true, null, 42]}"
    );
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected object");
    };
    assert_eq!(&OVERRIDES[entries[0].1.span.clone()], "[true, null, 42]");
    assert_eq!(
        &OVERRIDES[output.span.clone()],
        "$operationOutputSuffix: \"Response\""
    );
}

#[test]
fn suffixes_stay_local_and_assembly_matches_java_2_0() {
    let overrides = parse_document(OVERRIDES).unwrap();
    let defaults = parse_document(DEFAULTS).unwrap();
    assert_eq!(defaults.operation_input_suffix(), "Input");
    assert_eq!(defaults.operation_output_suffix(), "Output");
    assert_eq!(overrides.operation_input_suffix(), "Request");
    assert_eq!(overrides.operation_output_suffix(), "Response");
    let model = assemble(&[
        ("overrides.smithy", &overrides),
        ("defaults.smithy", &defaults),
    ])
    .unwrap();
    assert!(model.metadata.is_empty());
    assert_eq!(model.shapes.len(), 2);
    assert_eq!(
        model.shapes["example.controls#Name"],
        ResolvedShape::Simple(SimpleType::String)
    );
    assert_eq!(
        model.shapes["example.controls#Message"],
        ResolvedShape::Structure(vec![ResolvedMember {
            name: "name".into(),
            target: "example.controls#Name".into(),
        }])
    );
}

#[test_case(r#"$version: "2.1""#; "explicit minor")]
#[test_case(r#"$"vers\u0069on": "2""#; "escaped key and bare major")]
fn later_version_enables_earlier_tagged_controls(version: &str) {
    let source = format!(
        "$operationInputSuffix: #re \"Request\"\r\n\
         $extra: [#hex \"61\"]\r\n{version}\r\n\
         namespace demo\r\noperation Read {{ input := {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.effective_version, Version::V2_1);
    assert_eq!(doc.operation_input_suffix(), "Request");
    let StatementKind::Control { value, .. } = &doc.statements[0].kind else {
        panic!("missing suffix control");
    };
    assert_eq!(&source[value.span.clone()], r#"#re "Request""#);
    let model = assemble(&[("controls", &doc)]).unwrap();
    assert!(model.shapes.contains_key("demo#ReadRequest"));
}

#[test]
fn later_version_enables_tagged_object_values() {
    let source = "$x:{a:#re\"ok\" b:\"c\"}\n$version:\"2.1\"";
    let doc = parse_document(source).unwrap();
    assert_eq!(doc.effective_version, Version::V2_1);
    let StatementKind::Control { value, .. } = &doc.statements[0].kind else {
        panic!("missing control");
    };
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected object");
    };
    assert_eq!(entries[0].1.string_value(), Some("ok"));
    assert_eq!(entries[1].1.string_value(), Some("c"));
}

#[test_case("$version: \"2.0\""; "explicit minor")]
#[test_case("// $version: \"2.1\""; "version in comment")]
#[test_case("$other: \"$version: \\\"2.1\\\"\""; "version in string")]
fn earlier_tagged_controls_require_a_real_version(tail: &str) {
    let source = format!("$extra: #hex \"61\"\n{tail}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "tagged string literals require Smithy 2.1");
    assert_eq!(&source[error.span], "#");
}

#[test_case("$x: #hex \"61\"\n$version"; "plain key")]
#[test_case("$x: #re \"x\"\n$\"vers\\u0069on\""; "escaped key")]
#[test_case("$x:[#re\"\"\"\nabc\"]\n$version:\"2.2\"\n\"\"\"]\n$version"; "apparent declaration inside block")]
fn late_version_requires_colon(prefix: &str) {
    let source = format!("{prefix} \"2.1\"");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected colon after control key");
    assert_eq!(error.span, prefix.len() + 1..source.len());
}

#[test_case("[0, #re]", "2.1"; "end of array")]
#[test_case("{x: #re}", "2"; "end of object")]
#[test_case("#re", "2.1"; "end of control")]
#[test_case("[#]", "2"; "missing tag name")]
#[test_case("[#re \"a\u{1}b\"]", "2.1"; "invalid quoted body in array")]
#[test_case("{x: #hex \"\"\"\na\u{1}b\n\"\"\"}", "2"; "invalid block body in object")]
#[test_case("#re \"a\u{1}b\"", "2"; "invalid quoted body before newline")]
#[test_case("#re 42", "2.1"; "numeric body")]
#[test_case("#hex false", "2"; "boolean body")]
#[test_case("#b null", "2.1"; "null body")]
#[test_case("#re example#Shape$member", "2.1"; "shape ID body")]
#[test_case("#re Shape$member", "2"; "relative member ID body")]
#[test_case("#timestamp [1, true]", "2.1"; "array body")]
#[test_case("#re {key: null}", "2"; "object body")]
#[test_case("{key: #re 42}", "2.1"; "numeric body before object delimiter")]
#[test_case("{key: #re next: 1}", "2.1"; "missing body before object key")]
#[test_case("[#re false, 1]", "2.1"; "boolean body before array separator")]
#[test_case("#re 01", "2.1"; "invalid number body")]
#[test_case("#re #hex \"61\"", "2.1"; "tag as body")]
#[test_case("{key: #re #hex \"61\"}", "2.1"; "tag as body inside container")]
#[test_case("#re [!\n$version:\"2.0\"\n]", "2.1"; "malformed array containing a fake version")]
fn incomplete_tag_reports_same_error_before_version(value: &str, version: &str) {
    let control = format!("$x: {value}\n");
    let declaration = format!("$version: \"{version}\"\n");
    let early = parse_document(&format!("{declaration}{control}")).unwrap_err();
    let late = parse_document(&format!("{control}{declaration}")).unwrap_err();
    assert_eq!(late.message, early.message);
    assert_eq!(late.span.start + declaration.len(), early.span.start);
    assert_eq!(late.span.len(), early.span.len());
}

#[test_case("$x: #re \"ok\"\n", "x", ": true"; "plain duplicate after tag")]
#[test_case("$x: [String#re\"ok\"]\n", r#""\u0078""#, ": true"; "decoded duplicate after adjacent tag")]
#[test_case("$x: #re \"x\"\n", "x", ": 01"; "duplicate with invalid number")]
#[test_case("$x: #re \"x\"\n", "x", ":"; "duplicate with missing value")]
#[test_case("$x: #re \"x\"\n", "x", ": true !"; "duplicate with trailing junk")]
#[test_case("$x: #re \"x\"\n", "x", ": [1 : 2]"; "duplicate with malformed balanced array")]
#[test_case("$x: #re \"x\"\n", "x", ": ! \"\"\"\n$version:\"2.0\"\n\"\"\""; "duplicate with fake version in block before real version")]
#[test_case("$x: #re \"ok\"\n", "x", ": Shape$member !"; "duplicate with relative member ID and trailing junk")]
#[test_case("$x: #re \"ok\"\n", "x", ": example.ns#Shape$member !"; "duplicate with absolute member ID and trailing junk")]
#[test_case("$x: #re \"ok\"\n", "x", " true"; "duplicate with missing colon")]
#[test_case("$x: #re \"ok\"\n", "x", ""; "duplicate with missing colon and value")]
#[test_case("$x: #re \"ok\"\n", "x", " [!\n$version:\"2.0\"\n]"; "duplicate with missing colon and fake version in array")]
#[test_case("$x: #re \"ok\"\n", "x", " \"\"\"\n$version:\"2.0\"\n\"\"\""; "duplicate with missing colon and fake version in block")]
fn duplicate_control_reports_same_error_before_version(prefix: &str, key: &str, tail: &str) {
    let controls = format!("{prefix}${key}{tail}\n");
    let version = "$version:\"2.1\"\n";
    let early = parse_document(&format!("{version}{controls}")).unwrap_err();
    let late = parse_document(&format!("{controls}{version}")).unwrap_err();
    assert_eq!(early.message, "duplicate control key");
    assert_eq!(late.message, early.message);
    assert_eq!(late.span, prefix.len() + 1..prefix.len() + 1 + key.len());
    assert_eq!(
        early.span,
        late.span.start + version.len()..late.span.end + version.len()
    );
}

const AMBIGUOUS_CONTROL: &str = "$x:[#re\"\"\"\nabc\"]\n";
const BLOCK_DUPLICATE: &str = "$x:[\"\"\"\n\" \"\"\" #hex\"zz\"]\n";
const DUPLICATE_OBJECT_KEY: &str = "$x:{a:#re\"ok\" a:1}\n";
const DUPLICATE_EMPTY_ARRAY: &str = "$x:#re\"ok\"\n$x:[\"\"\"\"] !\n";
const MALFORMED_DUPLICATE_OBJECT: &str = "$x:{a:#re\"ok\" a:[\"\"\"\" !]}\n";
const MALFORMED_DUPLICATE_CONTROL: &str = "$x:#re\"ok\"\n$x:[\"\"\"\" !]\n";
const MALFORMED_ADJACENT_STRINGS: &str = "$x:#re\"ok\"\n$x:[\"\"\"abc\" !]\n";
const HIDDEN_VERSION_AFTER_EMPTY_STRINGS: &str =
    "$x:#re\"ok\"\n$x:[\"\"\"\" ! \"\"\"\n]\n$version:\"2.1\"\n\"\"\"]\n";
const HIDDEN_VERSION_AFTER_ADJACENT_STRINGS: &str =
    "$x:#re\"ok\"\n$x:[\"\"\"abc\" ! \"\"\"\n]\n$version:\"2.1\"\n\"\"\"]\n";
const HIDDEN_VERSION_IN_AMBIGUOUS_BLOCK: &str =
    "$x:#re\"ok\"\n$x:[! \"\"\"\nabc\"]\n$version:\"2.1\"\n\"\"\"]\n";
const INVALID_ARRAY_STRING: &str = r#"$x:[#re"ok""\q"]"#;
const INVALID_OBJECT_STRING: &str = r#"$x:{a:#re"ok" b:"\q"}"#;
const ADJACENT_OBJECT_STRINGS: &str = "$x:{a:#re\"ok\" b:\"\"\"c\":1}\n";
const OBJECT_STRINGS_BEFORE_HIDDEN_LEGACY: &str =
    "$x:{a:#re\"ok\" b:\"\"\"c\":1 d:\"\"\"\n}\n$version:\"2.0\"\n\"\"\"}\n";
const OBJECT_STRINGS_BEFORE_HIDDEN_LATEST: &str =
    "$x:{a:#re\"ok\" b:\"\"\"c\":1 d:\"\"\"\n}\n$version:\"2.1\"\n\"\"\"}";
const INVALID_ARRAY_WITH_HIDDEN_VERSION: &str =
    "$x:[#re\"ok\" \"\\q\" \"\"\"\n]\n$version:\"2.1\"\n\"\"\"]";
const SPLIT_MULTILINE_TAG: &str = "$x:[#re\"\"\"\nabc\" !]";
const SPLIT_TAG_AFTER_IDENTIFIER: &str = "$x:[String#re \"\"\"\nabc\" !]";
const AMBIGUOUS_RECOVERY_TAG: &str = "#re\"\"\"\nnext\" \"\"\"\n}\n\"\"\"";
const MALFORMED_CONTROL_BEFORE_AMBIGUOUS_TAG: &str =
    "$x:[#re\"ok\" ! #re\"\"\"\nnext\" \"\"\"\n}\n\"\"\"]\n";
const HIDDEN_VERSION_AFTER_RETRIED_TAG: &str =
    "$x:[#re\"ok\" ! #re\"\"\"\nnext\" \"\"\"\n}\n$version:\"2.1\"\n\"\"\"]";
const COMPLETE_TAG_BEFORE_MISMATCH: &str =
    "$x:[#re\"ok\" ! #re\"\"\"\nnext\"]\n$version:\"2.1\"\n\"\"\"}";
const OVERLAPPING_RECOVERY_BLOCKS: &str =
    "$x:[#re\"ok\" ! #re\"\"\"\nnext\" \"\"\"\n\"\"\"\n]\n$version:\"2.1\"\n\"\"\"}";
const OVERLAPPING_MALFORMED_BLOCK: &str =
    "$x:[#re\"ok\" ! #re\"\"\"\nnext\" \"\"\"\n#re\"\"\"bad\":1\"\n]\n$version:\"2.1\"\n\"\"\"}";
const HIDDEN_VERSION_IN_COMPLETE_TAG: &str =
    "$x:[#re\"ok\" ! #re\"\"\"\nabc\" !]\n$version:\"2.1\"\n\"\"\"]";
const INVALID_TAG_WITH_HIDDEN_VERSION: &str =
    "$x:[#re\"\"\"\nabc\"]\n$version:\"2.1\"\n\x01\"\"\"]";

#[test_case("$x:[String#hex\"zz\"]\n$y:[String#hex\"ww\"]", "2", "\"zz\"", "expected hexadecimal byte pairs"; "legacy pass locates version after two ambiguous tags")]
#[test_case("$x:#re\"ok\"\n$y:@", "2.1", "@", "expected node value"; "standalone annotation token before version")]
#[test_case("$x:#re\"ok\"\n$y:=", "2", "=", "expected node value"; "standalone assignment before version")]
#[test_case(INVALID_ARRAY_STRING, "2.1", r#""\q""#, "invalid string literal"; "invalid array string with explicit minor")]
#[test_case(INVALID_ARRAY_STRING, "2", r#""\q""#, "invalid string literal"; "invalid array string with bare major")]
#[test_case(INVALID_OBJECT_STRING, "2.1", r#""\q""#, "invalid string literal"; "invalid object string with explicit minor")]
#[test_case(INVALID_OBJECT_STRING, "2", r#""\q""#, "invalid string literal"; "invalid object string with bare major")]
#[test_case(r#"$x:{a:#re"ok" b 1}"#, "2.1", "1", "expected : after object key"; "missing colon in object")]
#[test_case(r#"$x:[#re"ok" 01]"#, "2.1", "01", "expected node value"; "invalid number in array")]
#[test_case(r#"$x:#re"ok" !"#, "2.1", "!", "expected a line break"; "trailing syntax after valid tag")]
#[test_case(INVALID_ARRAY_WITH_HIDDEN_VERSION, "2", r#""\q""#, "invalid string literal"; "real declaration after hidden version")]
#[test_case(SPLIT_MULTILINE_TAG, "2.1", "!", "expected node value"; "multiline split tag with explicit minor")]
#[test_case(SPLIT_MULTILINE_TAG, "2", "!", "expected node value"; "multiline split tag with bare major")]
#[test_case("$x:[#re \t\"\"\"\r\nabc\" !]", "2.1", "!", "expected node value"; "multiline split tag with gap and CRLF")]
#[test_case(HIDDEN_VERSION_IN_COMPLETE_TAG, "2", "!", "expected node value"; "real declaration after complete tagged block")]
#[test_case(INVALID_TAG_WITH_HIDDEN_VERSION, "2.1", &INVALID_TAG_WITH_HIDDEN_VERSION[7..36], "expected string after tag"; "real minor after closed invalid tagged block")]
#[test_case(INVALID_TAG_WITH_HIDDEN_VERSION, "2", &INVALID_TAG_WITH_HIDDEN_VERSION[7..36], "expected string after tag"; "real major after closed invalid tagged block")]
#[test_case(SPLIT_TAG_AFTER_IDENTIFIER, "2.1", "!", "expected node value"; "multiline tag after identifier with explicit minor")]
#[test_case(SPLIT_TAG_AFTER_IDENTIFIER, "2", "!", "expected node value"; "multiline tag after identifier with bare major")]
#[test_case("$x:[true#re \"\"\"\nabc\" !]", "2.1", "!", "expected node value"; "multiline tag after keyword")]
#[test_case("$x:[example.ns#Shape$member#re \"\"\"\nabc\" !]", "2.1", "!", "expected node value"; "multiline tag after qualified member ID")]
#[test_case("$x:[#re\"ok\" a.b.c\t#re\"\"\"\nabc\" !]", "2.1", "\t", "expected # in absolute shape ID"; "multiline tag after malformed dotted namespace")]
fn ordinary_control_syntax_error_matches_early_version(
    control: &str,
    version: &str,
    token: &str,
    message: &str,
) {
    let declaration = format!("$version:\"{version}\"\n");
    let early = parse_document(&format!("{declaration}{control}\n")).unwrap_err();
    let late = parse_document(&format!("{control}\n{declaration}")).unwrap_err();
    let start = control.find(token).unwrap();
    assert_eq!(late.message, message);
    assert_eq!(late.span, start..start + token.len());
    assert_eq!(early.message, message);
    let early_start = declaration.len() + start;
    assert_eq!(early.span, early_start..early_start + token.len());
}

#[test_case(INVALID_ARRAY_WITH_HIDDEN_VERSION, ""; "hidden latest without a real version")]
#[test_case(INVALID_ARRAY_WITH_HIDDEN_VERSION, "$version:\"2.0\"\n"; "hidden latest before real legacy version")]
#[test_case("$x:{a:#re\"ok\" b:!\n$version:\"2.1\"\n}", ""; "apparent declaration inside malformed object")]
#[test_case("$x:[#re\"ok\" !", "$version:\"2.1\"\n"; "unclosed array before version")]
#[test_case("$x:[#re\"ok\" !}", "$version:\"2.1\"\n"; "mismatched closer before version")]
#[test_case("$x:[#re\"ok\" !] $other:1", "$version:\"2.1\"\n"; "same-line control after malformed array")]
#[test_case(HIDDEN_VERSION_IN_COMPLETE_TAG, ""; "complete tagged block hides latest version")]
#[test_case(INVALID_TAG_WITH_HIDDEN_VERSION, ""; "closed invalid tagged block hides latest version")]
#[test_case(INVALID_TAG_WITH_HIDDEN_VERSION, "$version:\"2.0\"\n"; "closed invalid tagged block cannot override legacy version")]
#[test_case(HIDDEN_VERSION_IN_COMPLETE_TAG, "$version:\"2.0\"\n"; "complete tagged block before real legacy version")]
#[test_case("$x:[#re\"ok\" \"\"\"\nabc\" !]", "$version:\"2.1\"\n"; "unterminated plain block does not split")]
#[test_case("$x:#re\"ok\"\n$y:\"\"\"\na\x01b", "$version:\"2.1\"\n"; "unterminated raw control block hides version")]
#[test_case("$x:#re\"ok\"\n$y:\"a\x01b", "$version:\"2.1\"\n"; "unclosed raw control quote hides version")]
#[test_case("$x:[#re\"ok\" example.ns#re \"\"\"\nabc\" !]", "$version:\"2.1\"\n"; "qualified shape ID does not expose a tagged block")]
#[test_case("$x:[#re\"ok\" String#other \"\"\"\nabc\" !]", "$version:\"2.1\"\n"; "unregistered tag name remains a qualified shape ID")]
#[test_case("$x:[#re\"ok\" a.b.c}", "$version:\"2.1\"\n"; "mismatched delimiter after malformed dotted namespace")]
#[test_case("$x:[#re\"ok\" a.b.c\t#re\"\"\"\n]\n$version:\"2.1\"\n\"\"\"]", "$version:\"2.0\"\n"; "hidden declaration in block after malformed dotted namespace")]
#[test_case(OBJECT_STRINGS_BEFORE_HIDDEN_LATEST, ""; "ordinary object block cannot supply a version")]
#[test_case(OBJECT_STRINGS_BEFORE_HIDDEN_LATEST, "$version:\"2.0\"\n"; "ordinary object block cannot override real legacy version")]
#[test_case(COMPLETE_TAG_BEFORE_MISMATCH, ""; "failed retry cannot expose a version inside a complete tag")]
#[test_case(COMPLETE_TAG_BEFORE_MISMATCH, "$version:\"2.0\"\n"; "failed retry cannot override a real legacy version")]
#[test_case(COMPLETE_TAG_BEFORE_MISMATCH, "$version:\"2.1\"\n"; "failed retry cannot cross a mismatched closer to find a real version")]
#[test_case(HIDDEN_VERSION_AFTER_RETRIED_TAG, ""; "ordinary block after tag retry cannot supply a version")]
#[test_case(HIDDEN_VERSION_AFTER_RETRIED_TAG, "$version:\"2.0\"\n"; "ordinary block after tag retry cannot override a real legacy version")]
#[test_case(OVERLAPPING_RECOVERY_BLOCKS, ""; "tag retry cannot expose a version inside a previously scanned block")]
#[test_case(OVERLAPPING_RECOVERY_BLOCKS, "$version:\"2.0\"\n"; "overlapping blocks cannot override a real legacy version")]
#[test_case(OVERLAPPING_MALFORMED_BLOCK, ""; "tag retry cannot expose a version inside a previously scanned malformed tag")]
#[test_case(OVERLAPPING_MALFORMED_BLOCK, "$version:\"2.0\"\n"; "overlapping malformed tag cannot override a real legacy version")]
fn ordinary_control_recovery_requires_a_real_boundary(control: &str, tail: &str) {
    let error = parse_document(&format!("{control}\n{tail}")).unwrap_err();
    assert_eq!(error.message, "tagged string literals require Smithy 2.1");
    assert_eq!(&control[error.span], "#");
}

#[test_case("foo.bar", "2.1", "expected # in absolute shape ID"; "unfinished absolute ID before explicit minor")]
#[test_case("foo.bar", "2", "expected # in absolute shape ID"; "unfinished absolute ID before bare major")]
#[test_case("foo#", "2.1", "expected shape name"; "missing shape name before explicit minor")]
#[test_case("foo#Bar$", "2", "expected member name after $"; "missing member name before bare major")]
fn incomplete_control_id_stops_at_newline(id: &str, version: &str, message: &str) {
    check_incomplete_id(&format!("$x:#re\"ok\"\n$y:{id}\n"), version, message, "\n");
}

#[test_case("2.1"; "long dotted chain with explicit minor")]
#[test_case("2"; "long dotted chain with bare major")]
fn malformed_dotted_namespace_reaches_late_version(version: &str) {
    let namespace = "a.".repeat(8_191);
    let control = format!("$x:[#re\"ok\" {namespace}a]\n");
    check_incomplete_id(&control, version, "expected # in absolute shape ID", "]");
}

fn check_incomplete_id(control: &str, version: &str, message: &str, token: &str) {
    let declaration = format!("$version:\"{version}\"\n");
    let early = parse_document(&format!("{declaration}{control}")).unwrap_err();
    let late = parse_document(&format!("{control}{declaration}")).unwrap_err();
    assert_eq!(late.message, message);
    assert_eq!(&control[late.span.clone()], token);
    assert_eq!(early.message, late.message);
    assert_eq!(
        early.span,
        declaration.len() + late.span.start..declaration.len() + late.span.end
    );
}

#[test_case("String#re\"\"", "String"; "empty tag attached to relative identifier")]
#[test_case("String#re \"\"", "String#re"; "separated empty string after qualified ID")]
#[test_case("example.ns#re\"\"", "example.ns#re"; "empty string attached to dotted qualified ID")]
fn preserves_empty_array_values_at_identifier_boundaries(value: &str, id: &str) {
    let source = format!("$x:[{value}]\n$version:\"2.1\"\n");
    let document = parse_document(&source).unwrap();
    let StatementKind::Control { value, .. } = &document.statements[0].kind else {
        panic!("expected control");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].kind, NodeKind::ShapeId(id.into()));
    assert_eq!(items[1].string_value(), Some(""));
}

#[test_case(rusty_smithy_ast::MAX_NODE_DEPTH, "expected node value", "!"; "at the recovery depth limit")]
#[test_case(rusty_smithy_ast::MAX_NODE_DEPTH + 1, "tagged string literals require Smithy 2.1", "#"; "above the recovery depth limit")]
fn ordinary_control_recovery_bounds_container_depth(depth: usize, message: &str, token: &str) {
    let open = "[".repeat(depth - 1);
    let close = "]".repeat(depth);
    let source = format!("$x:[#re\"ok\" !{open}0{close}\n$version:\"2.1\"\n");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], token);
}

#[test_case(DUPLICATE_OBJECT_KEY, "2.1", 14..15, "duplicate object key"; "object key with explicit minor")]
#[test_case(DUPLICATE_OBJECT_KEY, "2", 14..15, "duplicate object key"; "object key with bare major")]
#[test_case(DUPLICATE_EMPTY_ARRAY, "2.1", 12..13, "duplicate control key"; "adjacent empty strings with explicit minor")]
#[test_case(DUPLICATE_EMPTY_ARRAY, "2", 12..13, "duplicate control key"; "adjacent empty strings with bare major")]
#[test_case("$x:{a:#re\"ok\" a:[!]} !\n", "2.1", 14..15, "duplicate object key"; "malformed value after duplicate object key")]
#[test_case("$x:#re\"ok\"\n$x:[\"\"\"\n$version:\"2.0\"\n\"\"\"] !\n", "2.1", 12..13, "duplicate control key"; "hidden legacy version before explicit minor")]
#[test_case(MALFORMED_DUPLICATE_OBJECT, "2.1", 14..15, "duplicate object key"; "malformed object child with explicit minor")]
#[test_case(MALFORMED_DUPLICATE_OBJECT, "2", 14..15, "duplicate object key"; "malformed object child with bare major")]
#[test_case(MALFORMED_DUPLICATE_CONTROL, "2.1", 12..13, "duplicate control key"; "malformed array with explicit minor")]
#[test_case(MALFORMED_DUPLICATE_CONTROL, "2", 12..13, "duplicate control key"; "malformed array with bare major")]
#[test_case(MALFORMED_ADJACENT_STRINGS, "2.1", 12..13, "duplicate control key"; "empty and nonempty adjacent strings with explicit minor")]
#[test_case(MALFORMED_ADJACENT_STRINGS, "2", 12..13, "duplicate control key"; "empty and nonempty adjacent strings with bare major")]
#[test_case("$x:#re\"ok\"\n$x:[\"\" \"abc\" !]\n", "2.1", 12..13, "duplicate control key"; "separated strings in malformed array")]
#[test_case(HIDDEN_VERSION_AFTER_EMPTY_STRINGS, "2", 12..13, "duplicate control key"; "only real declaration after malformed array")]
#[test_case(HIDDEN_VERSION_AFTER_ADJACENT_STRINGS, "2.1", 12..13, "duplicate control key"; "real declaration after block following adjacent strings")]
#[test_case("$x:[#re\"ok\" \"\"\"abc\":0]\n", "2", 19..20, "expected node value"; "colon after adjacent ordinary strings with bare major")]
#[test_case("$x:[#re\"ok\" \"\"\"abc\":0]\n", "2.1", 19..20, "expected node value"; "colon after adjacent ordinary strings with explicit minor")]
#[test_case("$x:#re\"ok\"\n$x:[\"\"\"abc\":0]\n", "2.1", 12..13, "duplicate control key"; "duplicate before colon after adjacent ordinary strings")]
#[test_case(ADJACENT_OBJECT_STRINGS, "2", 18..21, "expected whitespace or } after object value"; "adjacent object strings with early and late bare major")]
#[test_case(ADJACENT_OBJECT_STRINGS, "2.1", 18..21, "expected whitespace or } after object value"; "adjacent object strings with early and late explicit minor")]
#[test_case(OBJECT_STRINGS_BEFORE_HIDDEN_LEGACY, "2.1", 18..21, "expected whitespace or } after object value"; "adjacent object strings before ordinary block hiding legacy version")]
#[test_case("$x:{a:#re\"ok\" b:\"\"\"c\":1 d:#re\"\"\"bad\"\n}\n$version:\"2.0\"\n\"\"\"}\n", "2.1", 18..21, "expected whitespace or } after object value"; "adjacent object strings before malformed tagged block hiding legacy version")]
#[test_case(MALFORMED_CONTROL_BEFORE_AMBIGUOUS_TAG, "2.1", 12..13, "expected node value"; "retry complete array tag with early and late explicit minor")]
#[test_case(MALFORMED_CONTROL_BEFORE_AMBIGUOUS_TAG, "2", 12..13, "expected node value"; "retry complete array tag with early and late bare major")]
#[test_case("$x:[#re\"ok\" ! String#re \"\"\"\nnext\" \"\"\"\n}\n\"\"\"]\n", "2.1", 12..13, "expected node value"; "retry tag initially parsed as a qualified ID")]
#[test_case("$x:[#re\"ok\" ! #re\"\"\"\nnext\" \"\"\"\n}\n$version:\"2.0\"\n\"\"\"]\n", "2.1", 12..13, "expected node value"; "retried array tag before a block hiding legacy version")]
#[test_case("$x:#re\"ok\"\n$y:\"\\q\"\n", "2.1", 14..18, "invalid string literal"; "closed invalid escape before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y:\"\\q\"\n", "2", 14..18, "invalid string literal"; "closed invalid escape before bare major")]
#[test_case("$x:#re\"ok\"\n$y:\"\"\"\n\\q\n\"\"\"\n", "2.1", 14..24, "invalid string literal"; "closed invalid block before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y:\"\"\"\n\\q\n\"\"\"\n", "2", 14..24, "invalid string literal"; "closed invalid block before bare major")]
#[test_case("$x:#re\"ok\"\n$y:\"a\x01b\"\n", "2.1", 14..19, "expected node value"; "raw control quote before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y:\"a\x01b\"\n", "2", 14..19, "expected node value"; "raw control quote before bare major")]
#[test_case("$x:#re\"ok\"\n$y:\"\"\"\na\x01b\n\"\"\"\n", "2.1", 14..25, "expected node value"; "raw control block before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y:\"\"\"\na\x01b\n\"\"\"\n", "2", 14..25, "expected node value"; "raw control block before bare major")]
#[test_case("$x:#re\"ok\"\n$y:01\n", "2.1", 14..16, "expected node value"; "leading zero before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y:01\n", "2", 14..16, "expected node value"; "leading zero before bare major")]
#[test_case("$x:#re\"ok\"\n$y:-01.2e3 // invalid\r\n", "2.1", 14..21, "expected node value"; "negative leading zero before comment and CRLF")]
#[test_case("$x:#re\"ok\"\n$y:1E+\t\n", "2", 14..17, "expected node value"; "unfinished exponent before tab and newline")]
#[test_case("$x:#re\"ok\"\n$y:\n", "2.1", 14..15, "expected node value"; "empty value before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y: // empty\r\n", "2", 15..23, "expected node value"; "empty value before comment and bare major")]
#[test_case("$x:#re\"ok\"\n$y:\t\r\n$z:true\n", "2", 15..17, "expected node value"; "empty value before CRLF and valid control")]
#[test_case("$x:#re\"ok\"\n$y:/// doc\n", "2.1", 14..21, "expected node value"; "empty value before documentation")]
#[test_case("$x:#re\"ok\"\n$y:!\n", "2.1", 14..15, "expected node value"; "invalid punctuation before explicit minor")]
#[test_case("$x:#re\"ok\"\n$y:é // invalid\r\n", "2", 14..16, "expected node value"; "invalid multibyte token before bare major")]
#[test_case("$x:#re\"ok\"\n$y:___\n", "2", 14..17, "expected node value"; "invalid identifier before bare major")]
fn diagnostic_survives_control_value_recovery(
    controls: &str,
    version: &str,
    span: std::ops::Range<usize>,
    message: &str,
) {
    let declaration = format!("$version:\"{version}\"\n");
    let late = parse_document(&format!("{controls}{declaration}")).unwrap_err();
    let early = parse_document(&format!("{declaration}{controls}")).unwrap_err();
    assert_eq!(late.message, message);
    assert_eq!(late.span, span);
    assert_eq!(early.message, message);
    assert_eq!(
        early.span,
        declaration.len() + span.start..declaration.len() + span.end
    );
}

#[test_case("2.1"; "explicit minor")]
#[test_case("2"; "bare major")]
fn complete_array_tag_can_split_without_an_earlier_syntax_error(version: &str) {
    let source = format!("$x:[#re\"ok\" {AMBIGUOUS_RECOVERY_TAG}]\n$version:\"{version}\"\n");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.effective_version, Version::V2_1);
    let StatementKind::Control { value, .. } = &doc.statements[0].kind else {
        panic!("missing control");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(items.len(), 4);
}

#[test_case(64, 12..13, "expected node value"; "at the recovery retry limit")]
#[test_case(65, 4..5, "tagged string literals require Smithy 2.1"; "above the recovery retry limit")]
fn control_recovery_bounds_block_retries(
    blocks: usize,
    span: std::ops::Range<usize>,
    message: &str,
) {
    let bodies = format!(" {AMBIGUOUS_RECOVERY_TAG}").repeat(blocks);
    let source = format!("$x:[#re\"ok\" !{bodies}]\n$version:\"2.1\"\n");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, span);
}

#[test_case(DUPLICATE_OBJECT_KEY, ""; "object key with omitted version")]
#[test_case(DUPLICATE_OBJECT_KEY, "$version:\"2.0\"\n"; "object key with legacy version")]
#[test_case(DUPLICATE_EMPTY_ARRAY, ""; "adjacent empty strings with omitted version")]
#[test_case("$x:#re\"ok\"\n$x:[\"\"\"\n$version:\"2.1\"\n\"\"\"] !\n", ""; "duplicate control with hidden latest version")]
#[test_case("$x:{a:#re\"ok\" a:\"\"\"\n$version:\"2.1\"\n\"\"\"}\n", ""; "duplicate object key with hidden latest version")]
#[test_case(HIDDEN_VERSION_AFTER_EMPTY_STRINGS, ""; "hidden latest version after adjacent empty strings")]
#[test_case(HIDDEN_VERSION_AFTER_ADJACENT_STRINGS, ""; "hidden latest version after adjacent nonempty string")]
#[test_case(HIDDEN_VERSION_AFTER_ADJACENT_STRINGS, "$version:\"2.0\"\n"; "legacy declaration after block following adjacent strings")]
#[test_case(HIDDEN_VERSION_IN_AMBIGUOUS_BLOCK, "$version:\"2.0\"\n"; "valid block precedes adjacent string interpretation")]
#[test_case("$x:#re\"ok\"\n$x:[! \"\"\"\"\"\n]\n$version:\"2.1\"\n\"\"\"]\n", ""; "hidden latest version in block adjacent to empty string")]
#[test_case(MALFORMED_DUPLICATE_CONTROL, "$version:\"2.0\"\n"; "malformed array with legacy version")]
fn duplicate_recovery_cannot_enable_latest_syntax(controls: &str, declaration: &str) {
    let error = parse_document(&format!("{controls}{declaration}")).unwrap_err();
    assert_eq!(error.message, "tagged string literals require Smithy 2.1");
    assert_eq!(&controls[error.span], "#");
}

#[test_case("2.1"; "explicit minor")]
#[test_case("2"; "bare major")]
fn duplicate_precedes_invalid_hex_after_ambiguous_block(version: &str) {
    let declaration = format!("$version:\"{version}\"\n");
    let controls = format!("{AMBIGUOUS_CONTROL}{BLOCK_DUPLICATE}");
    let late = parse_document(&format!("{controls}{declaration}")).unwrap_err();
    let early = parse_document(&format!("{declaration}{controls}")).unwrap_err();
    assert_eq!(late.message, "duplicate control key");
    assert_eq!(
        late.span,
        AMBIGUOUS_CONTROL.len() + 1..AMBIGUOUS_CONTROL.len() + 2
    );
    assert_eq!(early.message, late.message);
    assert_eq!(
        early.span,
        declaration.len() + late.span.start..declaration.len() + late.span.end
    );
}

#[test_case("2.1"; "explicit minor")]
#[test_case("2"; "bare major")]
fn ambiguous_block_with_valid_hex_keeps_the_decoded_value(version: &str) {
    let source =
        format!("{AMBIGUOUS_CONTROL}$x:[\"\"\"\n\" \"\"\" #hex\"61\"]\n$version:\"{version}\"");
    let document = parse_document(&source).unwrap();
    let [control, declaration] = document.statements.as_slice() else {
        panic!("expected one control and a version declaration");
    };
    assert!(matches!(declaration.kind, StatementKind::Version(_)));
    let StatementKind::Control { value, .. } = &control.kind else {
        panic!("expected control");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(
        items.last().and_then(|item| item.string_value()),
        Some("YQ==")
    );
}

#[test_case("2.1"; "explicit minor")]
#[test_case("2"; "bare major")]
fn successful_strict_replay_survives_discovery_retry_limit(version: &str) {
    use std::fmt::Write as _;

    let mut controls = "$x:[#hex\"\"\"\nzz\" \"\"\"\n] // \"\"\"]\n".to_owned();
    for i in 0..7 {
        writeln!(controls, "$a{i}:[#re\"\"\"\nfoo\" \"\"\"\n] // \"\"\"]").unwrap();
    }
    let declaration = format!("$version:\"{version}\"\n");
    let early = parse_document(&format!("{declaration}{controls}")).unwrap();
    let late = parse_document(&format!("{controls}{declaration}")).unwrap();
    assert_eq!(late.effective_version, Version::V2_1);
    assert_eq!(early.statements.len(), 9);
    assert_eq!(late.statements.len(), early.statements.len());
    let StatementKind::Version(version) = &late.statements[8].kind else {
        panic!("expected late version declaration");
    };
    assert_eq!(version.span.start, controls.len() + "$version:".len());
    for (early_control, late_control) in early.statements[1..].iter().zip(&late.statements[..8]) {
        let (
            StatementKind::Control {
                key: early_key,
                value: early_value,
            },
            StatementKind::Control {
                key: late_key,
                value: late_value,
            },
        ) = (&early_control.kind, &late_control.kind)
        else {
            panic!("expected control values");
        };
        let (NodeKind::Array(early_items), NodeKind::Array(late_items)) =
            (&early_value.kind, &late_value.kind)
        else {
            panic!("expected control arrays");
        };
        assert_eq!(early_key.value, late_key.value);
        assert!(
            late_items
                .iter()
                .any(|item| item.string_value().is_some_and(|text| !text.is_empty()))
        );
        assert!(
            early_items
                .iter()
                .map(|item| item.string_value())
                .eq(late_items.iter().map(|item| item.string_value()))
        );
    }
}

#[test_case("", "#", "tagged string literals require Smithy 2.1"; "omitted version")]
#[test_case("$version:\"2.0\"\n", "#", "tagged string literals require Smithy 2.1"; "legacy version")]
#[test_case("$version:\"2.2\"\n", "\"2.2\"", "unsupported Smithy version"; "unsupported version")]
fn ambiguous_block_duplicate_requires_a_supported_version(
    declaration: &str,
    token: &str,
    message: &str,
) {
    let source = format!("{AMBIGUOUS_CONTROL}{BLOCK_DUPLICATE}{declaration}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], token);
}

#[test_case("2", " !"; "bare major with trailing junk")]
#[test_case("2.1", " !"; "explicit minor with trailing junk")]
#[test_case("2.1", ""; "completed control before document retry")]
fn exhausted_block_alternatives_keep_the_first_error(version: &str, tail: &str) {
    let control = format!("$x:[#hex\"\"\"\nzz\"\"\"]{tail}\n");
    let declaration = format!("$version:\"{version}\"\n");
    let early = parse_document(&format!("{declaration}{control}")).unwrap_err();
    let late = parse_document(&format!("{control}{declaration}")).unwrap_err();
    assert_eq!(late.message, "expected hexadecimal byte pairs");
    assert_eq!(&control[late.span.clone()], "\"\"\"\nzz\"\"\"");
    assert_eq!(early.message, late.message);
    assert_eq!(
        early.span,
        declaration.len() + late.span.start..declaration.len() + late.span.end
    );
}

#[test]
fn long_tag_chain_reports_the_second_hash_with_early_or_late_version() {
    let version = "$version:\"2.1\"\n";
    let control = format!("$x: {}\"ok\"\n", "#re ".repeat(16_384));
    let early = parse_document(&format!("{version}{control}")).unwrap_err();
    let late = parse_document(&format!("{control}{version}")).unwrap_err();
    assert_eq!(late.message, "expected string after tag");
    assert_eq!(late.span, 8..9);
    assert_eq!(early.message, late.message);
    assert_eq!(early.span, version.len() + 8..version.len() + 9);
}

#[test_case("#re #re \"line\n$version:\\\"2.1\\\"\nend\""; "multiline quoted string")]
#[test_case("#re #re \"\"\"\n$version:\"2.1\"\n\"\"\""; "text block")]
#[test_case("#re #re \"\"\"bad\"\n$version:\"2.1\"\n\"\"\""; "malformed block opener")]
#[test_case("#re [!\n$version:\"2.1\"\n]"; "balanced array")]
#[test_case("#re {!\n$version:\"2.1\"\n}"; "balanced object")]
#[test_case("#re [!\n$version:\"2.1\""; "unclosed array")]
#[test_case("#re #re \"line\n$version:\"2.1\""; "unclosed quoted string")]
fn recovery_does_not_promote_version_text_in_a_body(body: &str) {
    let source = format!("$x: {body}\n");
    let omitted = parse_document(&source).unwrap_err();
    assert_eq!(omitted.message, "expected node value");
    assert_eq!(omitted.span, 4..5);
    let legacy = parse_document(&format!("{source}$version:\"2.0\"\n")).unwrap_err();
    assert_eq!(legacy, omitted);
}

#[test_case(": ! "; "malformed body")]
#[test_case(" "; "missing colon")]
fn duplicate_recovery_does_not_promote_version_text_in_a_block(delimiter: &str) {
    let controls = format!("$x: #re \"ok\"\n$x{delimiter}\"\"\"\n$version:\"2.1\"\n\"\"\"\n");
    let omitted = parse_document(&controls).unwrap_err();
    assert_eq!(omitted.message, "tagged string literals require Smithy 2.1");
    assert_eq!(omitted.span, 4..5);
    let legacy = parse_document(&format!("{controls}$version:\"2.0\"\n")).unwrap_err();
    assert_eq!(legacy, omitted);
}

#[test_case("$x: #re $other: true\n"; "control on the same line")]
#[test_case("$x: #re Shape$other: true\n"; "adjacent control after malformed tag")]
#[test_case("$x: #re example.ns#Shape$other : true\n"; "adjacent control after qualified tag body")]
#[test_case("$x: #re Shape $other: true\n"; "separate control after malformed tag")]
#[test_case("$x: #re #re \"ok\" $other: true\n"; "control after tag chain on the same line")]
#[test_case("$x: #re 42\n$other true\n"; "control missing a colon")]
#[test_case("$x: #re 42\nnamespace example\n"; "version after namespace")]
#[test_case("$x: #re [1\n"; "unclosed tag body")]
#[test_case("$x: #re \"ok\"\n$x: true\n$other true\n"; "malformed control after duplicate")]
#[test_case("$x: #re \"ok\"\n$x: 01 $other: true\n"; "control after malformed duplicate on the same line")]
#[test_case("$x: #re \"ok\"\n$x: 01\n$other: 01\n"; "invalid unrelated body after duplicate")]
#[test_case("$x: #re \"ok\"\n$y: 01 $other: true\n"; "same line control after invalid number")]
#[test_case("$x: #re \"ok\"\n$y: 01\n$other: 01\n"; "unrelated second invalid number")]
#[test_case("$x:#re\"ok\"\n$y:01\n$other:[01]\n"; "invalid number then malformed array")]
#[test_case("$x:#re\"ok\"\n$other:[01]\n$y:01\n"; "malformed array then invalid number")]
#[test_case("$x:#re\"ok\"\n$y:01\n$other:\"\\q\"\n"; "invalid number then malformed quote")]
#[test_case("$x:#re\"ok\"\n$other:\"\\q\"\n$y:01\n"; "malformed quote then invalid number")]
#[test_case("$x:#re\"ok\"\n$y:01\n$other:#hex\"zz\"\n"; "invalid number then invalid tag payload")]
#[test_case("$x:#re\"ok\"\n$other:#hex\"zz\"\n$y:01\n"; "invalid tag payload then invalid number")]
#[test_case("$x:#re\"ok\"\n$y:\n$z:01\n"; "empty value then invalid number")]
#[test_case("$x:#re\"ok\"\n$z:01\n$y:\n"; "invalid number then empty value")]
#[test_case("$x:#re\"ok\"\n$y: $z:true\n"; "same-line control is not an empty value boundary")]
#[test_case("$x:#re\"ok\"\n$y:! $z:true\n"; "same-line control after invalid punctuation")]
#[test_case("$x:#re\"ok\"\n$y:!\n$z:é\n"; "unrelated second invalid token")]
#[test_case("$x:#re\"ok\"\n$y:! true\n"; "invalid punctuation is not the entire value")]
#[test_case("$x:#re\"ok\"\n$y:@other\n"; "annotation is not a standalone token")]
#[test_case("$x: #re \"ok\"\n$x: [01\n"; "unclosed duplicate body")]
#[test_case("$x: #re \"ok\"\n$x: [01}\n"; "mismatched duplicate delimiters")]
#[test_case("$x: #re \"ok\"\n$x true $other: 1\n"; "same-line control after missing colon")]
#[test_case("$x: #re \"ok\"\n$x: Shape$other: 1\n"; "adjacent same-line control with colon")]
#[test_case("$x: #re \"ok\"\n$x: Shape$member $other true\n"; "same-line malformed control after member ID")]
#[test_case("$x: #re \"ok\"\n$x [!\n"; "unclosed array after missing colon")]
fn recovery_does_not_skip_to_an_unrelated_version(controls: &str) {
    let before_version = parse_document(controls).unwrap_err();
    let with_version = parse_document(&format!("{controls}$version:\"2.1\"\n")).unwrap_err();
    assert_eq!(with_version, before_version);
}

#[test_case("", 4..5, "expected node value"; "omitted version after non-string body")]
#[test_case("$version:\"2.0\"", 4..5, "expected node value"; "legacy version after non-string body")]
#[test_case("$version:\"2.1\"", 8..10, "expected string after tag"; "latest version after non-string body")]
fn numeric_tag_body_uses_declared_grammar(
    version: &str,
    span: std::ops::Range<usize>,
    message: &str,
) {
    let source = format!("$x: #re 42\n{version}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, span);
}

#[test_case("#hex \"zz\"", "2.1"; "nested tag explicit minor")]
#[test_case("#hex \"zz\"", "2"; "nested tag bare major")]
#[test_case("String#hex\"zz\"", "2.1"; "no legacy tokenization explicit minor")]
#[test_case("String#hex\"zz\"", "2"; "no legacy tokenization bare major")]
fn invalid_nested_tag_before_late_version(value: &str, version: &str) {
    let source = format!("$extra: [{value}]\n$version: \"{version}\"");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected hexadecimal byte pairs");
    assert_eq!(&source[error.span], "\"zz\"");
}

#[test_case("$extra: #hex \"61\"\n$version: \"2.1\""; "tag before version")]
#[test_case("$x:[#re\"\"\"\nabc\"]\n$version:\"2.0\"\n\"\"\"]\n$version:\"2\""; "retry exposes earlier minor")]
#[test_case("$x:[#re\"\"\"\n\" \"\"\"\n]\n$version:\"2\"\n\"\"\"]\n$version:\"2\""; "same version after retry")]
#[test_case("$x:[#re\"\"\"\n\" \"\"\"\n]\n$version:\"2.0\"\n\"\"\"]\n$version:\"2\""; "version after block retry")]
fn late_version_preserves_the_following_syntax_error(controls: &str) {
    let source = format!("{controls}\nmetadata x = ]");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.span, source.len() - 1..source.len());
    assert_eq!(error.message, "expected node value");
}

#[test_case("2", 7..10, "raw text block must start with a newline"; "bare major")]
#[test_case("2.1", 7..10, "raw text block must start with a newline"; "explicit minor")]
#[test_case("2.0", 4..5, "tagged string literals require Smithy 2.1"; "legacy")]
fn malformed_array_block_before_version(
    version: &str,
    span: std::ops::Range<usize>,
    message: &str,
) {
    let source = format!("$x:[#re\"\"\"abc\"\"\"]\n$version:\"{version}\"");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, span);
}

#[test_case("$version:\"2.1\"", "\"\"\"", "raw text block must start with a newline"; "explicit minor")]
#[test_case("$version:\"2\"", "\"\"\"", "raw text block must start with a newline"; "bare major")]
#[test_case("$version:\"2.0\"", "#", "tagged string literals require Smithy 2.1"; "legacy")]
#[test_case("", "#", "tagged string literals require Smithy 2.1"; "omitted")]
fn malformed_block_before_version(tail: &str, span: &str, message: &str) {
    let source = format!("$extra: #re\"\"\"abc\"\"\"\n{tail}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], span);
}

#[test_case("zz", "\"2.1\"", "\"zz\"", "expected hexadecimal byte pairs"; "invalid preceding hex")]
#[test_case("61", "\"2.2\"", "\"2.2\"", "unsupported Smithy version"; "unsupported later version")]
#[test_case("zz", "\"2.0\"", "#", "tagged string literals require Smithy 2.1"; "legacy invalid hex")]
#[test_case("61", "42", "42", "expected quoted version string"; "numeric later version")]
#[test_case("61", r#""\q""#, r#""\q""#, "expected quoted version string"; "invalid later version escape")]
#[test_case("61", "", "", "expected quoted version string"; "missing later version value")]
fn selects_late_control_diagnostic(hex: &str, version: &str, span: &str, message: &str) {
    let source = format!("$extra: #hex \"{hex}\"\n$version: {version}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(&source[error.span], span);
    assert_eq!(error.message, message);
}

const INPUT_TAG: &str = "$operationInputSuffix: #re \"Request\"\n";
const TIMESTAMP: &str = r#"#timestamp "1970-01-01T00:00:00Z""#;

#[test_case("2", INPUT_TAG, "42"; "bare major numeric suffix after tag")]
#[test_case("2.1", INPUT_TAG, "42"; "explicit minor numeric suffix after tag")]
#[test_case("2", "", TIMESTAMP; "bare major timestamp suffix")]
#[test_case("2.1", "", TIMESTAMP; "explicit minor timestamp suffix")]
fn late_version_preserves_suffix_type_error(version: &str, prefix: &str, value: &str) {
    let source = format!("{prefix}$operationOutputSuffix: {value}\n$version:\"{version}\"");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected string for operation suffix");
    assert_eq!(&source[error.span], value);
}

#[test_case("$operationOutputSuffix: 42\n$version:\"2.1\""; "late version")]
#[test_case("$version:\"2.1\"\n$operationOutputSuffix: 42"; "version first")]
fn suffix_error_precedes_invalid_control(controls: &str) {
    let source = format!("{controls}\n$x:]");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected string for operation suffix");
    assert_eq!(&source[error.span], "42");
}

#[test]
fn retries_controls_when_block_hides_an_earlier_minor() {
    let source = "$x:[#re\"\"\"\n\" \"\"\"\n]\n$version:\"2.0\"\n\"\"\"]\n$version:\"2\"";
    let document = parse_document(source).unwrap();
    assert_eq!(document.effective_version, Version::V2_1);
    assert_eq!(document.statements.len(), 2);
    let StatementKind::Version(version) = &document.statements[1].kind else {
        panic!("missing version");
    };
    assert_eq!(&source[version.span.clone()], "\"2\"");
}

#[test_case("\n$version:\"2.0\""; "explicit original minor")]
#[test_case(""; "omitted version")]
fn hidden_version_cannot_enable_tags(tail: &str) {
    let source = format!("$x:[#re\"\"\"\n\" \"\"\"\n]\n$version:\"2\"\n\"\"\"]{tail}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "tagged string literals require Smithy 2.1");
    assert_eq!(error.span, 4..5);
}

#[test]
fn ignores_unresolved_ids_in_unknown_controls() {
    let doc = parse_document("$version: \"2.0\"\n$unknown: [Missing]").unwrap();
    let model = assemble(&[("unknown.smithy", &doc)]).unwrap();
    assert!(model.metadata.is_empty() && model.shapes.is_empty());
}

#[test]
fn rejects_numeric_suffix_at_java_2_0_location() {
    let source = include_str!("../../fixtures/controls/wrong-type.smithy");
    let error = parse_document(source).unwrap_err();
    let start = "$version: \"2.0\"\n".len() + 24;
    assert_eq!(error.span, start..start + 1);
    assert_eq!(error.message, "expected string for operation suffix");
}

#[test_case("String", "Blob"; "relative IDs")]
#[test_case("true.ns#Type", "false#Type"; "keyword namespace prefixes")]
#[test_case("null$member", "true#Type$member"; "keyword member ID prefixes")]
fn reads_bare_suffixes_without_changing_shape_id_nodes(input_suffix: &str, output_suffix: &str) {
    let source = format!(
        "$version: \"2.0\"\n$operationInputSuffix: {input_suffix}\n$operationOutputSuffix: {output_suffix}"
    );
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.operation_input_suffix(), input_suffix);
    assert_eq!(doc.operation_output_suffix(), output_suffix);
    let [_, input, output] = doc.statements.as_slice() else {
        panic!("expected version and both suffix controls");
    };
    for (control, suffix) in [(input, input_suffix), (output, output_suffix)] {
        let StatementKind::Control { value, .. } = &control.kind else {
            panic!("expected suffix control");
        };
        assert_eq!(value.kind, NodeKind::ShapeId(suffix.into()));
        assert_eq!(&source[value.span.clone()], suffix);
    }
}

#[test_case("$operationInputSuffix: [1]", "[1]"; "array")]
#[test_case("$operationOutputSuffix: {x: [1]}", "{x: [1]}"; "object")]
#[test_case("$operationOutputSuffix: null", "null"; "null")]
#[test_case("$operationOutputSuffix: false", "false"; "boolean")]
fn rejects_non_string_suffix(control: &str, bad: &str) {
    let source = format!("$version: \"2.0\"\n{control}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected string for operation suffix");
    assert_eq!(&source[error.span], bad);
}

#[test_case("$\"vers\\u0069on\": \"2\"", "\"vers\\u0069on\""; "escaped version")]
#[test_case("$x: true\n$\"\\u0078\": 1", "\"\\u0078\""; "unknown")]
#[test_case("$\"operationInputSuffix\": \"X\"\n$operationInputSuffix: \"Y\"", "operationInputSuffix"; "quoted suffix")]
fn rejects_duplicate_decoded_key(body: &str, duplicate: &str) {
    let source = format!("$version: \"2.0\"\n{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "duplicate control key");
    assert_eq!(error.span.start, source.rfind(duplicate).unwrap());
    assert_eq!(&source[error.span], duplicate);
}

#[test]
fn rejects_duplicate_decoded_object_key_at_the_second_key() {
    let prefix = "$x: { x: true ";
    let duplicate = r#""\u0078""#;
    let error = parse_document(&format!("{prefix}{duplicate}: 1 }}")).unwrap_err();
    assert_eq!(error.message, "duplicate object key");
    assert_eq!(error.span, prefix.len()..prefix.len() + duplicate.len());
}

#[test_case("metadata a = 1"; "after metadata")]
#[test_case("namespace demo"; "after namespace")]
#[test_case("namespace demo\nstring Name"; "after shape")]
fn rejects_late_control(before: &str) {
    let source = format!("$version: \"2.0\"\n{before}\n$x: true");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(
        error.message,
        "controls must precede metadata and namespace"
    );
    assert_eq!(&source[error.span], "$");
}

#[test_case("$version: \"2.0\"\n", Some("2.0"), Version::V2_0; "explicit 2.0")]
#[test_case("$version: \"2.1\"\n", Some("2.1"), Version::V2_1; "explicit 2.1")]
#[test_case("$version: \"2\"\n", Some("2"), Version::V2_1; "latest supported minor")]
#[test_case("", None, Version::V2_0; "omitted")]
fn selects_version_per_file(header: &str, declared: Option<&str>, effective: Version) {
    let source = format!("{header}$operationOutputSuffix: \"\"\"\nResult\"\"\"");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.effective_version, effective);
    assert_eq!(
        doc.statements.iter().find_map(|s| match &s.kind {
            StatementKind::Version(text) => Some(text.value.as_str()),
            _ => None,
        }),
        declared
    );
    assert_eq!(doc.operation_input_suffix(), "Input");
    assert_eq!(doc.operation_output_suffix(), "Result");
    let tagged = parse_document(&format!("{source}\nmetadata a = #hex \"01\""));
    match effective {
        Version::V2_0 => assert_eq!(
            tagged.unwrap_err().message,
            "tagged string literals require Smithy 2.1"
        ),
        Version::V2_1 => assert_eq!(tagged.unwrap().effective_version, effective),
    }
}

#[test_case("#", "expected node value"; "bare hash")]
#[test_case("#\"unterminated", "expected node value"; "unterminated quote without tag")]
#[test_case("# hex \"01\"", "expected node value"; "separated tag identifier")]
#[test_case("#1 \"01\"", "expected node value"; "adjacent number")]
#[test_case("#__ \"01\"", "expected node value"; "underscores without identifier")]
#[test_case("#hex", "expected node value"; "missing opening quote")]
#[test_case("#hex true", "expected node value"; "unquoted payload")]
#[test_case("#hex\n\"01\"", "expected node value"; "newline before opening quote")]
#[test_case("#hex\"01\"", "tagged string literals require Smithy 2.1"; "adjacent opening quote")]
#[test_case("#hex \"01\"", "tagged string literals require Smithy 2.1"; "space before opening quote")]
#[test_case("#hex\t\"", "tagged string literals require Smithy 2.1"; "tab before unterminated quote")]
#[test_case("#_9unknown \t\"x\"", "tagged string literals require Smithy 2.1"; "unknown valid tag name")]
fn distinguishes_tagged_string_prefixes(value: &str, message: &str) {
    let prefix = "$version: \"2.0\"\nmetadata a = ";
    let error = parse_document(&format!("{prefix}{value}")).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
}

#[test_case("2.2"; "unsupported minor")]
#[test_case("3"; "unsupported major")]
fn rejects_unsupported_versions_after_other_controls(version: &str) {
    let source = format!("$future: true\n$version: \"{version}\"");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "unsupported Smithy version");
    assert_eq!(&source[error.span], format!("\"{version}\""));
}

#[test_case("1 name: String", "1", "expected member name"; "integer without dot")]
#[test_case("1 . name: String", "1", "expected member name"; "space before dot")]
#[test_case("42.\tname: String", "42", "member indexes require Smithy 2.1"; "tab after dot")]
#[test_case("-1. name: String", "-1", "expected member name"; "negative index")]
#[test_case("0. name: String", "0", "expected member name"; "zero index")]
#[test_case("01. name: String", "01", "expected member name"; "leading zero")]
#[test_case("1.name: String", "1", "expected member name"; "missing space after dot")]
#[test_case("1.\nname: String", "1", "expected member name"; "newline after dot")]
#[test_case("1.5. name: String", "1.5", "expected member name"; "fractional index")]
#[test_case("1e+2. name: String", "1e+2", "expected member name"; "exponent index")]
fn distinguishes_member_index_prefixes(member: &str, token: &str, message: &str) {
    let prefix = "$version: \"2.0\"\nnamespace demo\nstructure S { ";
    let source = format!("{prefix}{member} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, prefix.len()..prefix.len() + token.len());
    assert_eq!(&source[error.span], token);
}

#[test_case("$", r#""\q""#, ": 1"; "invalid escape in control key")]
#[test_case("metadata ", "\"\"\"\nkey\"\"\"", " = 1"; "text block metadata key")]
#[test_case("metadata x = { ", "1", ": 1 }"; "numeric object key")]
fn rejects_invalid_keys_at_the_key(prefix: &str, key: &str, suffix: &str) {
    let source = format!("{prefix}{key}{suffix}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected identifier or quoted key");
    assert_eq!(error.span, prefix.len()..prefix.len() + key.len());
}

#[test_case("[String]"; "inline list")]
#[test_case("{String: String}"; "inline map")]
fn gates_new_member_syntax(target: &str) {
    let prefix = "$version: \"2.0\"\nnamespace demo\nstructure S { names: ";
    let source = format!("{prefix}{target} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "inline collections require Smithy 2.1");
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
}
