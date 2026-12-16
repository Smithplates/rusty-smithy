use rusty_smithy_ast::{NodeKind, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{DiagnosticKind, Severity, assemble, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

const SOURCE: &str = include_str!("../../fixtures/traits/annotations.smithy");
const HEADER: &str = "$version: \"2.0\"\nnamespace example.traits\n";

#[test]
fn attaches_documentation_before_explicit_traits() {
    let doc = parse_document(SOURCE).unwrap();
    assert!(doc.dangling_documentation.is_empty());
    let [_, _, _, _, _, declaration, _, _] = doc.statements.as_slice() else {
        panic!("expected three raw documentation lines");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected Record")
    };
    let docs = shape.annotations.documentation.as_ref().unwrap();
    assert_eq!(docs.value, "Café\n\n  details");
    assert_eq!(&SOURCE[docs.span.clone()], "/// Café\n///\n///   details");
    let [deprecated] = shape.annotations.traits.as_slice() else {
        panic!("expected deprecated")
    };
    assert_eq!(&SOURCE[deprecated.span.clone()], "@deprecated()");
    assert_eq!(declaration.span.start, deprecated.span.start);
    assert_eq!(deprecated.value, None);
    let ShapeKind::Structure {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected structure")
    };
    let [member] = members.as_slice() else {
        panic!("expected name")
    };
    assert_eq!(&SOURCE[member.span.clone()], "@required name: String");
    let label = member.annotations.documentation.as_ref().unwrap();
    assert_eq!(label.value, "Label");
    assert_eq!(label.span, documentation[0].span);
    assert_eq!(member.annotations.traits[0].id.value, "required");
    assert_eq!(member.annotations.traits[0].value, None);
}

#[test]
fn preserves_singular_and_block_apply_in_order() {
    let doc = parse_document(SOURCE).unwrap();
    let [.., single, block] = doc.statements.as_slice() else {
        panic!("expected apply")
    };
    let StatementKind::Apply {
        target,
        traits,
        is_block: false,
    } = &single.kind
    else {
        panic!("expected single")
    };
    assert_eq!(
        &SOURCE[single.span.clone()],
        r#"apply Record @tags(["top"])"#
    );
    assert_eq!(target.value, "Record");
    assert_eq!(traits[0].id.value, "tags");
    let NodeKind::Array(tags) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected tags")
    };
    assert_eq!(tags[0].kind, NodeKind::String("top".into()));
    let StatementKind::Apply {
        target,
        traits,
        is_block: true,
    } = &block.kind
    else {
        panic!("expected block")
    };
    assert_eq!(
        &SOURCE[block.span.clone()],
        SOURCE[single.span.end..].trim()
    );
    assert_eq!(target.value, "example.traits#Record$name");
    assert_eq!(&SOURCE[target.span.clone()], target.value);
    let [length, deprecated] = traits.as_slice() else {
        panic!("expected two traits")
    };
    assert_eq!(&SOURCE[deprecated.span.clone()], "@deprecated");
    assert_eq!(&SOURCE[length.id.span.clone()], "smithy.api#length");
    let value = length.value.as_ref().unwrap();
    assert_eq!(&SOURCE[value.span.clone()], r#"min: 1, "max": 20"#);
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected shorthand")
    };
    let [(min, one), (max, twenty)] = entries.as_slice() else {
        panic!("expected length bounds")
    };
    assert_eq!(min.value, "min");
    assert_eq!(one.kind, NodeKind::Number("1".into()));
    assert_eq!(&SOURCE[max.span.clone()], "\"max\"");
    assert_eq!(max.value, "max");
    assert_eq!(&SOURCE[twenty.span.clone()], "20");
}

#[test_case("@t", None; "omitted")]
#[test_case("@t( , )", None; "empty")]
#[test_case("@t(null)", Some(&NodeKind::Null); "explicit null")]
#[test_case("@t(false)", Some(&NodeKind::Boolean(false)); "boolean")]
#[test_case("@t(a.b#C$d)", Some(&NodeKind::ShapeId("a.b#C$d".into())); "member ID")]
#[test_case("@t(\"C$d\")", Some(&NodeKind::String("C$d".into())); "quoted member")]
#[test_case("@t({})", Some(&NodeKind::Object(vec![])); "explicit object")]
fn preserves_argument(annotation: &str, expected: Option<&NodeKind>) {
    let source = format!("{HEADER}{annotation} string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let t = &shape.annotations.traits[0];
    assert_eq!(&source[t.span.clone()], annotation);
    assert_eq!(t.value.as_ref().map(|node| &node.kind), expected);
}

#[test]
fn permits_adjacent_shorthand_pairs_and_comments_before_colon() {
    let source = format!("{HEADER}@t(\"x\" // key\n: []y: {{}})@t string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let [first, second] = shape.annotations.traits.as_slice() else {
        panic!("expected duplicate traits")
    };
    assert_eq!(first.id.value, second.id.value);
    let NodeKind::Object(entries) = &first.value.as_ref().unwrap().kind else {
        panic!("expected shorthand")
    };
    assert_eq!(entries.len(), 2);
}

#[test]
fn counts_shorthand_toward_node_depth() {
    let prefix = format!("{HEADER}@t(x: {}", "[".repeat(63));
    let suffix = format!("{}) string S", "]".repeat(63));
    assert!(parse_document(&format!("{prefix}null{suffix}")).is_ok());
    let error = parse_document(&format!("{prefix}[]{suffix}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
}

#[test]
fn ignores_inline_and_separates_non_adjacent_groups() {
    let source = format!(
        "{HEADER}string S /// inline\r\n/// old\r\n\r\n  /// current\r\n\t///\tmore\r\n@t\r\n/// late\r\nstructure T {{ /// inline\r\n a: S }}"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements.last().unwrap().kind else {
        panic!("expected T")
    };
    assert_eq!(
        shape.annotations.documentation.as_ref().unwrap().value,
        "current\n\tmore"
    );
    let ShapeKind::Structure { members, .. } = &shape.kind else {
        panic!("expected structure")
    };
    assert!(members[0].annotations.documentation.is_none());
    let [old, late] = doc.dangling_documentation.as_slice() else {
        panic!("expected two groups")
    };
    assert_eq!(&source[old.clone()], "/// old");
    assert_eq!(&source[late.clone()], "/// late");
}

#[test]
fn reports_unattached_member_and_shape_documentation() {
    let source = include_str!("../../fixtures/traits/dangling.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("dangling", &doc)]);
    assert!(report.model.is_some());
    let [member, shape] = report.diagnostics.as_slice() else {
        panic!("expected warnings")
    };
    assert_eq!(member.kind, DiagnosticKind::DanglingDocumentation);
    assert_eq!(shape.severity(), Severity::Warning);
    assert_eq!(&source[member.primary.span.clone()], "/// No member");
    assert_eq!(&source[shape.primary.span.clone()], "/// No shape");
}

#[test_case("@t string S", "@t"; "shape")]
#[test_case("/// doc\nstring S", "/// doc"; "documentation")]
#[test_case("structure S { @t name: String }", "@t"; "member")]
#[test_case("apply S @t", "apply S @t"; "single")]
#[test_case("apply S$name { @t }", "apply S$name { @t }"; "block")]
fn assembly_never_drops_traits(body: &str, expected: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnsupportedTraits
    );
    assert_eq!(&source[assemble(&files).unwrap_err().span], expected);
}

#[test]
fn rejects_duplicate_decoded_argument() {
    let source = include_str!("../../fixtures/traits/duplicate.smithy");
    let error = parse_document(source).unwrap_err();
    assert_eq!(error.message, "duplicate object key");
    assert_eq!(&source[error.span], r#""m\u0069n""#);
}

#[test_case("@t(1, ", "2", ") string S"; "two positional")]
#[test_case("@t(x: true, ", "1", ") string S"; "mixed arguments")]
#[test_case("@t(x:", ")", " string S"; "missing value")]
#[test_case("@t(42", "", ""; "missing close")]
#[test_case("@t ", "(", ") string S"; "space before parentheses")]
#[test_case("@", " ", "t string S"; "space after at")]
#[test_case("@t ", "apply", " S @t"; "annotated apply")]
#[test_case("apply S", "@", "t"; "missing target separator")]
#[test_case("apply S$", " ", "@t"; "missing member name")]
#[test_case("apply S @a ", "@", "b"; "second singular trait")]
#[test_case("apply S { ", "string", " T }"; "declaration in block")]
#[test_case("structure S { @t ", "}", ""; "missing member")]
#[test_case("apply S @t\n", "use", " a#T"; "late import")]
fn rejects_invalid_traits(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + bad.len());
}

#[test]
fn requires_namespace_before_apply() {
    assert_eq!(parse_document("apply S @t").unwrap_err().span, 0..5);
}
