use rusty_smithy_ast::{OperationIo, OperationPropertyKind, ShapeKind, StatementKind, Target};
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, Severity, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{Version, from_json_ast, to_idl_with_version};
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace ns\n";

#[test_case(false, None; "provider first")]
#[test_case(true, None; "consumer first")]
#[test_case(false, Some("@private"); "inaccessible target provider first")]
#[test_case(true, Some("@private"); "inaccessible target consumer first")]
#[test_case(false, Some(""); "intermittently visible target provider first")]
#[test_case(true, Some(""); "intermittently visible target consumer first")]
fn changing_resource_only_provider_closes_marker_cycle(reverse: bool, marker: Option<&str>) {
    let providers = parse_document(
        "namespace ns\n@mixin @input structure Mark {id: String}\n\
         @mixin structure Fields {id: Integer}\nresource R {properties: {id: Z}}\n\
         @mixin structure Provider for R {$id}\n@mixin structure Bridge with [Fields Provider] {$id}",
    ).unwrap();
    let extra = if marker.is_some() { "data#Q" } else { "" };
    let source = format!("namespace ns\nstructure Z with [Mark Bridge {extra}] {{$id}}");
    let consumers = parse_document(&source).unwrap();
    let data = if let Some(marker) = marker {
        parse_document(&format!(
            "namespace data\n{marker} structure A with [ns#Mark ns#Bridge] {{$id}}\n\
             resource Back {{properties: {{id: A}}}}\n@mixin structure Q for Back {{$id}}"
        ))
    } else {
        parse_document("namespace ns\nstructure A with [Mark Bridge] {$id}")
    }
    .unwrap();
    let mut files = [
        ("providers", &providers),
        ("consumers", &consumers),
        ("data", &data),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let roots: Vec<_> = report
        .diagnostics
        .iter()
        .filter_map(|d| match &d.kind {
            Kind::UnstableMixinTargets(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        roots,
        [if marker == Some("") { "data#A" } else { "ns#Z" }],
        "{report:?}"
    );
    let private = report
        .diagnostics
        .iter()
        .find(|d| d.kind == Kind::PrivateTarget("data#A".into()));
    assert_eq!(
        private.map(|d| (d.primary.source.as_str(), &source[d.primary.span.clone()])),
        (marker == Some("@private")).then_some(("consumers", "$id"))
    );
}

#[test_case("Mark Bridge A", "@input @mixin(localTraits: [input])", "", "", "", "ns#Z"; "local marker and unrelated inherited member")]
#[test_case("Mark Bridge A", "@input @mixin(localTraits: [input])", "", "id: String", "", "ns#Z"; "stable agreeing member cannot connect unrelated changes")]
#[test_case("Mark Bridge", "@input @mixin(localTraits: [input])", "", "id: String", "", "ns#Z"; "stable member without consumer edge")]
#[test_case("Mark Bridge", "@input @mixin(localTraits: [input])", "", "", "", "ns#Z"; "downstream mixin absent")]
#[test_case("A Mark Bridge", "@mixin", "", "", "", "ns#Z"; "later parent overrides marker")]
#[test_case("Mark Bridge A", "@mixin", "", "", "", "ns#A"; "winning inherited marker closes cycle")]
#[test_case("Mark Bridge A", "@private @mixin", "", "", "", "ns#A"; "stable privacy does not mask changing input")]
#[test_case("Mark Bridge A", "@input @mixin(localTraits: [input])", "Bridge", "", "", "ns#A"; "relevant member closes cycle despite local marker")]
#[test_case("Mark Bridge A", "@input @mixin(localTraits: [input])", "", "", "other: Boolean", "ns#Z"; "ignored override on unrelated member")]
fn marker_cycle_follows_contributions(
    parents: &str,
    marker: &str,
    extra: &str,
    member: &str,
    local: &str,
    expected: &str,
) {
    let source = format!(
        "{HEADER}@mixin @input structure Mark {{id: String}}\n\
         @mixin structure Fields {{id: Integer}}\n\
         resource R {{properties: {{id: Z}}}}\n\
         @mixin structure Provider for R {{$id}}\n\
         @mixin structure Bridge with [Fields Provider] {{$id}}\n\
         structure Z with [{parents}] {{$id {local}}}\n\
         @mixin @input structure MarkOther {{other: String}}\n\
         @mixin structure OtherFields {{other: Integer}}\n\
         resource Back {{properties: {{other: Z}}}}\n\
         @mixin structure Other for Back {{$other}}\n\
         @mixin structure OtherBridge with [OtherFields Other] {{$other}}\n\
         {marker} structure A with [MarkOther OtherBridge {extra}] {{$other {member}}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let mut roots = report.diagnostics.iter().filter_map(|d| match &d.kind {
        Kind::UnstableMixinTargets(id) => Some((id.as_str(), &source[d.primary.span.clone()])),
        _ => None,
    });
    assert_eq!(
        roots.next(),
        Some((expected, expected.strip_prefix("ns#").unwrap())),
        "{report:?}"
    );
    assert!(roots.next().is_none());
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, report.diagnostics[0].primary.span);
    assert_eq!(strict.message, report.diagnostics[0].kind.to_string());
}

#[test_case("ns", "ns", "ns", "@input", false, "ns#Z"; "same namespace ignores varying privacy")]
#[test_case("ns", "ns", "ns", "@input", true, "ns#Z"; "explicit same namespace checks IO but not privacy")]
#[test_case("data", "ns", "ns", "@error(\"client\")", false, "ns#A"; "resource checks target privacy")]
#[test_case("ns", "data", "ns", "@error(\"client\")", false, "ns#A"; "eliding provider checks target privacy")]
#[test_case("ns", "data", "ns", "@error(\"client\")", true, "ns#A"; "explicit provider checks target privacy")]
#[test_case("ns", "ns", "data", "@error(\"client\")", false, "ns#A"; "inheriting bridge checks target privacy")]
fn marker_cycle_uses_target_visibility(
    resource: &str,
    provider: &str,
    bridge: &str,
    mark: &str,
    explicit: bool,
    expected: &str,
) {
    let roots = parse_document(&format!(
        "{HEADER}@mixin {mark} structure Mark {{id: String}}\n\
         @mixin structure Fields {{id: Integer}}\n\
         structure Z with [Mark {bridge}#Bridge A] {{$id}}\n\
         @mixin @input @private structure MarkOther {{other: String}}\n\
         @mixin structure OtherFields {{other: Integer}}\n\
         @input @mixin(localTraits: [input]) structure A with [MarkOther {bridge}#OtherBridge] {{$other}}"
    )).unwrap();
    let resources = parse_document(&format!(
        "namespace {resource}\nresource R {{properties: {{id: ns#Z}}}}\n\
         resource Back {{properties: {{other: ns#Z}}}}"
    ))
    .unwrap();
    let other = if explicit {
        "{other: ns#Z}".to_owned()
    } else {
        format!("for {resource}#Back {{$other}}")
    };
    let providers = parse_document(&format!(
        "namespace {provider}\n@mixin structure Provider for {resource}#R {{$id}}\n\
         @mixin structure Other {other}"
    ))
    .unwrap();
    let bridges = parse_document(&format!(
        "namespace {bridge}\n@mixin structure Bridge with [ns#Fields {provider}#Provider] {{$id}}\n\
         @mixin structure OtherBridge with [ns#OtherFields {provider}#Other] {{$other}}"
    ))
    .unwrap();
    let files = [
        ("roots", &roots),
        ("resources", &resources),
        ("providers", &providers),
        ("bridges", &bridges),
    ];
    let report = assemble_with_diagnostics(&files);
    let origins: Vec<_> = report
        .diagnostics
        .iter()
        .filter_map(|d| match &d.kind {
            Kind::UnstableMixinTargets(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(origins, [expected], "{report:?}");
}

#[test_case(false, true; "private identifier first")]
#[test_case(true, true; "private identifier last")]
#[test_case(false, false; "conflicting resource first")]
#[test_case(true, false; "conflicting resource last")]
fn competing_resource_targets(reverse: bool, private: bool) {
    let key = if private { "Key" } else { "String" };
    let data = parse_document(&format!(
        "namespace data\n@private string Key\nresource R {{identifiers: {{id: {key}}} properties: {{id: Integer}}}}"
    )).unwrap();
    let source = "namespace ns\n@mixin @input structure M {id: String}\n\
        structure S for data#R with [M] {$id}\nresource Other {properties: {value: S}}";
    let api = parse_document(source).unwrap();
    let mut files = [("data", &data), ("api", &api)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let expected = if private {
        Kind::PrivateTarget("data#Key".into())
    } else {
        Kind::ConflictingElision {
            member: "id".into(),
            first: "smithy.api#String".into(),
            second: "smithy.api#Integer".into(),
        }
    };
    let finding = report
        .diagnostics
        .iter()
        .find(|d| d.kind == expected)
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&source[finding.primary.span.clone()], "$id");
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| matches!(d.kind, Kind::InvalidRelationship { .. })),
        "{report:?}"
    );
}

#[test_case(false, "", "ns"; "unresolved marker first")]
#[test_case(true, "", "ns"; "unresolved marker last")]
#[test_case(false, "@private", "ns"; "private parent first")]
#[test_case(true, "@private", "ns"; "private parent last")]
#[test_case(false, "@private", "data"; "local private parent first")]
#[test_case(true, "@private", "data"; "local private parent last")]
fn unresolved_marker_defers_elision(reverse: bool, marker: &str, namespace: &str) {
    let base = parse_document(&format!(
        "namespace data\n{marker} @mixin(localTraits: [Unknown]) structure M {{id: String}}"
    ))
    .unwrap();
    let source = format!("namespace {namespace}\nstructure S with [data#M] {{$id}}");
    let api = parse_document(&source).unwrap();
    let mut files = [("base", &base), ("api", &api)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let blocked = !marker.is_empty() && namespace != "data";
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::UnknownTraitValueTarget("data#Unknown".into()))
    );
    let token = |kind| {
        report
            .diagnostics
            .iter()
            .find(|d| d.kind == kind)
            .map(|d| &source[d.primary.span.clone()])
    };
    assert_eq!(
        token(Kind::PrivateMixin("data#M".into())),
        blocked.then_some("data#M"),
        "{report:?}"
    );
    assert_eq!(
        token(Kind::MissingElision("id".into())),
        blocked.then_some("$id"),
        "{report:?}"
    );
    assert_eq!(report.diagnostics.len(), if blocked { 3 } else { 1 });
}

#[test_case("structure S ", ""; "named structure")]
#[test_case("operation O {input := @sensitive ", "}"; "annotated inline input")]
#[test_case("operation O {output :=\t", "}"; "inline output with tab")]
#[test_case("operation O {input := @sensitive()\n\t", "}"; "annotated inline input with indentation")]
fn preserves_binding_and_elision(prefix: &str, suffix: &str) {
    let source =
        format!("{HEADER}// café\r\n{prefix}for\tother#R {{ @required $id, $code }}{suffix}");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements.last().unwrap().kind else {
        panic!()
    };
    let shape = match &shape.kind {
        ShapeKind::Operation { properties, .. } => {
            let (OperationPropertyKind::Input(OperationIo::Inline(io))
            | OperationPropertyKind::Output(OperationIo::Inline(io))) = &properties[0].kind
            else {
                panic!()
            };
            io.as_ref()
        }
        _ => shape,
    };
    let binding = shape.resource.as_ref().unwrap();
    assert_eq!(&source[binding.span.clone()], "for\tother#R");
    assert_eq!(&source[binding.target.span.clone()], "other#R");
    assert_eq!(binding.target.value, "other#R");
    let [id, code] = shape.kind.members() else {
        panic!()
    };
    assert_eq!(&source[id.span.clone()], "@required $id");
    assert_eq!(&source[id.name.span.clone()], "id");
    assert!(matches!(&id.target, Target::Elided(span) if &source[span.clone()] == "$id"));
    assert_eq!(&source[code.span.clone()], "$code");
}

#[test_case("structure S for R$x {}", "$"; "member qualified resource")]
#[test_case("structure S for R for T {}", "for"; "second binding")]
#[test_case("structure S for\nR {}", "\n"; "binding requires space")]
#[test_case("structure S {$ id}", " "; "detached dollar")]
#[test_case("structure S {$id: String}", ":"; "explicit and elided")]
#[test_case("structure S {id: String $id}", "id"; "duplicate elided")]
#[test_case("structure S {$id id: String}", "id"; "duplicate explicit")]
#[test_case("enum E {$id}", "$"; "enum member")]
#[test_case("operation O for R {}", "for"; "operation binding")]
#[test_case("structure S with [M] for R {}", "for"; "resource must precede mixins")]
#[test_case("operation O {output := with [M] for R {}}", "for"; "inline binding order")]
#[test_case("operation O {input :=for R {$id } }", "for"; "inline binding without space")]
#[test_case("operation O {input := @sensitive()for R {$id } }", "for"; "inline binding without space after trait")]
#[test_case("operation O {input := @sensitive()\nfor R {$id } }", "for"; "newline alone before inline binding")]
#[test_case("operation O {input :=,for R {$id } }", "for"; "comma alone before inline binding")]
#[test_case("structure S for R {x: String$id}", "$"; "dollar adjacent to explicit target")]
#[test_case("structure S for R {@required$id}", "}"; "dollar adjacent to bare trait")]
fn rejects_invalid_syntax(body: &str, token: &str) {
    let source = format!("{HEADER}{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(&source[error.span.clone()], token);
    assert_eq!(error.span.start, source.rfind(token).unwrap());
}

#[test_case("structure S", "$id other: Integer", "id: Key other: Integer"; "subset and order")]
#[test_case("structure S", "id: Integer", "id: Integer"; "explicit target wins")]
#[test_case("structure S", "x: String $id", "x: String id: Key"; "dollar separated from explicit target")]
#[test_case("structure S", "@required()$id", "@required id: Key"; "dollar adjacent to parenthesized trait")]
#[test_case("list S", "$member", "member: Key"; "list member")]
#[test_case("map S", "$key value: String", "key: Key value: String"; "map key")]
#[test_case("union S", "$id", "id: Key"; "union variant")]
fn matches_explicit_aggregate(shape: &str, fields: &str, explicit: &str) {
    let common = "resource R {identifiers: {id: Key key: Key member: Key}}\nstring Key";
    let load = |binding: &str, members: &str| {
        let doc = parse_document(&format!(
            "{HEADER}{shape}{binding} {{ {members} }}\n{common}"
        ))
        .unwrap();
        assemble(&[("input", &doc)]).unwrap()
    };
    assert_eq!(load(" for R", fields), load("", explicit));
}

#[test_case("use types#Key\n", "types#Key"; "resource file import")]
#[test_case("", "ns#Key"; "same namespace declaration")]
fn resolves_in_resource_scope(import: &str, target: &str) {
    let api = parse_document(&format!("{HEADER}structure S for R {{$id}}")).unwrap();
    let resource = parse_document(&format!(
        "{HEADER}{import}@private resource R {{identifiers: {{id: Key}}}}"
    ))
    .unwrap();
    let local = parse_document(&format!("{HEADER}string Key")).unwrap();
    let types = parse_document("$version: \"2.0\"\nnamespace types\nstring Key").unwrap();
    let model = assemble(&[
        ("api", &api),
        ("resource", &resource),
        ("local", &local),
        ("types", &types),
    ])
    .unwrap();
    assert_eq!(model.shapes["ns#S"].members()[0].target, target);
}

#[test_case("structure S for R {$id}\nresource R {identifiers: {id: Key}}\nenum Key { One = \"one\"\n}", "S", "Key"; "forward string enum identifier")]
#[test_case("@readonly operation Read {\noutput := for R {$id}\n}\nresource R {properties: {id: Data} read: Read}\nstructure Data {}", "ReadOutput", "Data"; "forward aggregate property")]
fn binds_eligible_targets_before_they_are_resolved(body: &str, shape: &str, target: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let model = assemble(&[("api", &doc)]).unwrap();
    assert_eq!(
        model.shapes[&format!("ns#{shape}")].members()[0].target,
        format!("ns#{target}")
    );
}

#[test_case("structure S for Missing {}", "Missing", &Kind::UnknownTarget("ns#Missing".into()); "missing without elisions")]
#[test_case("structure S for String {$id}", "String", &Kind::InvalidRelationship { property: "for", target: "smithy.api#String".into() }; "prelude is not a resource")]
#[test_case("structure S {$id}", "$id", &Kind::MissingElision("id".into()); "unbound")]
#[test_case("list S {$member}", "$member", &Kind::MissingElision("member".into()); "unresolved is not absent")]
#[test_case("union S {$id}", "$id", &Kind::MissingElision("id".into()); "unresolved is not empty")]
#[test_case("@mixin resource M {}\nstructure S for M {}", "M", &Kind::MixinTarget("ns#M".into()); "direct resource mixin binding")]
#[test_case("operation O {input := for R {$Id}}\nresource R {identifiers: {id: String}}", "$Id", &Kind::MissingElision("Id".into()); "case sensitive inline lookup")]
#[test_case("operation O {output := for R {$missing}}\nresource R {}", "$missing", &Kind::MissingElision("missing".into()); "missing output property")]
#[test_case("structure S with [Unknown] {$id}", "Unknown", &Kind::UnknownTarget("ns#Unknown".into()); "unknown mixin")]
#[test_case("operation O {input := with [Unknown] {$id}}", "Unknown", &Kind::UnknownTarget("ns#Unknown".into()); "unknown inline mixin")]
#[test_case("@mixin structure M with [Unknown] {}\nstructure S with [M] {$id}", "Unknown", &Kind::UnknownTarget("ns#Unknown".into()); "unknown ancestor mixin")]
#[test_case("@mixin structure A with [Unknown] {}\n@mixin structure M with [A] {}\nstructure S with [M] {$id}", "Unknown", &Kind::UnknownTarget("ns#Unknown".into()); "unknown through two accepted mixins")]
#[test_case("resource R {identifiers: {id: String}}\nstructure S for R with [Unknown] {$id}", "Unknown", &Kind::UnknownTarget("ns#Unknown".into()); "unknown mixin with valid resource binding")]
#[test_case("@mixin structure M {}\nstructure S with [M] {$missing}", "$missing", &Kind::MissingElision("missing".into()); "valid mixin missing name")]
fn diagnoses_binding_or_member(body: &str, token: &str, kind: &Kind) {
    let source = format!("{HEADER}// café\r\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(&finding.kind, kind);
    assert_eq!(finding.severity(), Severity::Error);
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&source[finding.primary.span.clone()], token);
    assert_eq!(
        assemble(&[("api", &doc)]).unwrap_err().span,
        finding.primary.span
    );
}

#[test_case("structure M {}", &Kind::NotAMixin("ns#M".into()); "not a mixin")]
#[test_case("@mixin structure M with [String] {}", &Kind::UnknownTarget("smithy.api#String".into()); "known prelude ancestor cannot supply an elision")]
#[test_case("@mixin list M {member: String}", &Kind::MixinKind("ns#M".into()); "wrong kind")]
fn invalid_mixin_keeps_its_diagnostic(parent: &str, kind: &Kind) {
    let doc = parse_document(&format!("{HEADER}{parent}\nstructure S with [M] {{$id}}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [missing, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(missing.kind, Kind::MissingElision("id".into()));
    assert_eq!(&invalid.kind, kind);
}

#[test_case("structure A with [Unknown] {}", Kind::NotAMixin("ns#A".into()); "non mixin")]
#[test_case("@mixin union A with [Unknown] {x: String}", Kind::MixinKind("ns#A".into()); "wrong kind")]
#[test_case("@mixin structure A with [Unknown A] {}", Kind::MixinCycle("ns#A".into()); "cyclic")]
fn rejected_parent_cannot_hide_missing_elision(parent: &str, rejection: Kind) {
    let source = format!("{HEADER}{parent}\nstructure S with [A] {{$id}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let has = |kind| report.diagnostics.iter().any(|d| d.kind == kind);
    assert!(has(Kind::UnknownTarget("ns#Unknown".into())), "{report:?}");
    assert!(has(rejection), "{report:?}");
    assert!(has(Kind::MissingElision("id".into())), "{report:?}");
}

#[test]
fn restored_parent_recovers_unknown_ancestry_after_marker_retry() {
    let data = parse_document(
        "namespace data\n@mixin @private structure Fields {key: Integer}\n\
         resource R {identifiers: {key: String}}\n\
         @mixin structure A for R with [Fields Unknown] {$key}",
    )
    .unwrap();
    let api = parse_document("namespace api\nstructure S with [data#A] {$id}").unwrap();
    let report = assemble_with_diagnostics(&[("data", &data), ("api", &api)]);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::UnknownTarget("data#Unknown".into()))
    );
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| matches!(d.kind, Kind::MissingElision(_) | Kind::PrivateMixin(_))),
        "{report:?}"
    );
}

#[test]
fn mixin_lookup_reports_mismatched_case_at_elision() {
    let source = format!("{HEADER}@mixin structure M {{id: String}}\nstructure S with [M] {{$Id}}");
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [elision, case] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(elision.kind, Kind::MissingElision("Id".into()));
    assert_eq!(&source[elision.primary.span.clone()], "$Id");
    assert_eq!(assemble(&files).unwrap_err().span, elision.primary.span);
    assert_eq!(
        case.kind,
        Kind::MemberCaseConflict("ns#S$Id".into(), "ns#S$id".into())
    );
    assert_eq!(&source[case.primary.span.clone()], "Id");
}

#[test_case("Get", Some("other#Get"); "imported leaf")]
#[test_case("other#Get", None; "absolute leaf")]
fn locates_invalid_explicit_leaf(target: &str, import: Option<&str>) {
    let use_clause = import.map_or_else(String::new, |id| format!("use {id}\n"));
    let source = format!("{HEADER}{use_clause}structure S {{id: {target}}}");
    let doc = parse_document(&source).unwrap();
    let other = parse_document("namespace other\noperation Get {}").unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc), ("other", &other)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(finding.kind, Kind::InvalidMemberTarget("other#Get".into()));
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&source[finding.primary.span.clone()], target);
    assert_eq!(
        finding.related.as_ref().map(|related| {
            assert_eq!(related.source, "api");
            &source[related.span.clone()]
        }),
        import
    );
}

#[test]
fn locates_explicit_unit_after_failed_elision() {
    let source = format!("{HEADER}structure S for R {{$missing, x: Unit}}\nresource R {{}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let finding = report
        .diagnostics
        .iter()
        .find(|d| matches!(d.kind, Kind::UnitTarget(_)))
        .unwrap();
    assert_eq!(&source[finding.primary.span.clone()], "Unit");
}

#[test_case("Integer", true; "contradictory candidates")]
#[test_case("smithy.api#String", false; "same absolute target")]
fn distinguishes_elision_conflicts_from_invalid_resource_fields(property: &str, conflict: bool) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{id: {property}}}}}\nstructure S for R {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| matches!(d.kind, Kind::InvalidResourceField(_)))
    );
    let ambiguity = report
        .diagnostics
        .iter()
        .find(|d| matches!(d.kind, Kind::ConflictingElision { .. }));
    assert_eq!(ambiguity.is_some(), conflict);
    if let Some(d) = ambiguity {
        assert_eq!(&source[d.primary.span.clone()], "$id");
        assert_eq!(&source[d.related.as_ref().unwrap().span.clone()], "R");
        assert!(
            matches!(&d.kind, Kind::ConflictingElision { first, second, .. }
            if first == "smithy.api#String" && second == "smithy.api#Integer")
        );
    }
}

#[test_case("Unknown", "String"; "unknown identifier")]
#[test_case("String", "Unknown"; "unknown property")]
#[test_case("Unknown", "Missing"; "both unknown")]
fn locates_unknown_resource_candidates_at_the_declaration(identifier: &str, property: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: {identifier}}} properties: {{id: {property}}}}}\nstructure S for R {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let unknown: Vec<_> = report
        .diagnostics
        .iter()
        .filter_map(|finding| match &finding.kind {
            Kind::UnknownTarget(id) => {
                let token = &source[finding.primary.span.clone()];
                assert_eq!(finding.primary.source, "api");
                assert_eq!(id, &format!("ns#{token}"));
                Some(token)
            }
            Kind::ConflictingElision { .. } | Kind::MissingElision(_) => panic!("{finding:?}"),
            _ => None,
        })
        .collect();
    let expected: Vec<_> = [identifier, property]
        .into_iter()
        .filter(|&target| target != "String")
        .collect();
    assert_eq!(unknown, expected);
}

#[test_case("identifiers", "Op", "operation Op {}", &Kind::InvalidRelationship {property: "identifiers", target: "ns#Op".into()}; "forward operation identifier")]
#[test_case("properties", "Op", "operation Op {}", &Kind::InvalidRelationship {property: "properties", target: "ns#Op".into()}; "forward operation property")]
#[test_case("identifiers", "Integer", "", &Kind::InvalidRelationship {property: "identifiers", target: "smithy.api#Integer".into()}; "non-string prelude identifier")]
#[test_case("identifiers", "Unit", "", &Kind::InvalidRelationship {property: "identifiers", target: "smithy.api#Unit".into()}; "unit identifier")]
#[test_case("properties", "Unit", "", &Kind::InvalidRelationship {property: "properties", target: "smithy.api#Unit".into()}; "unit property")]
#[test_case("properties", "Service", "service Service {}", &Kind::InvalidRelationship {property: "properties", target: "ns#Service".into()}; "forward service property")]
#[test_case("properties", "Child", "resource Child {}", &Kind::InvalidRelationship {property: "properties", target: "ns#Child".into()}; "resource property")]
#[test_case("properties", "OpOutput", "operation Op {output := {}}", &Kind::InvalidRelationship {property: "properties", target: "ns#OpOutput".into()}; "forward generated output property")]
#[test_case("properties", "Input", "@mixin @input structure Base {}\nstructure Input with [Base] {}", &Kind::InvalidRelationship {property: "properties", target: "ns#Input".into()}; "forward inherited input property")]
#[test_case("identifiers", "Input", "@input string Input", &Kind::InvalidRelationship {property: "identifiers", target: "ns#Input".into()}; "string marked as input")]
#[test_case("properties", "M", "@mixin string M", &Kind::MixinTarget("ns#M".into()); "mixin property")]
#[test_case("identifiers", "M", "@mixin string M", &Kind::MixinTarget("ns#M".into()); "mixin identifier")]
#[test_case("properties", "required", "", &Kind::InvalidRelationship {property: "properties", target: "smithy.api#required".into()}; "prelude trait property")]
#[test_case("identifiers", "Custom", "@trait string Custom", &Kind::InvalidRelationship {property: "identifiers", target: "ns#Custom".into()}; "forward trait identifier")]
#[test_case("properties", "smithy.api#NonEmptyString", "", &Kind::UnknownTarget("smithy.api#NonEmptyString".into()); "private prelude property")]
fn rejects_ineligible_resource_candidates(
    role: &str,
    target: &str,
    definition: &str,
    expected: &Kind,
) {
    let other_role = if role == "identifiers" {
        "properties"
    } else {
        "identifiers"
    };
    let source = format!(
        "{HEADER}structure S for R {{$id}}\nresource R {{{role}: {{id: {target}}} {other_role}: {{id: String}}}}\n{definition}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let first = &report.diagnostics[0];
    assert_eq!(&first.kind, expected, "{report:?}");
    assert_eq!(first.primary.source, "api");
    assert_eq!(&source[first.primary.span.clone()], target);
    assert_eq!(
        assemble(&[("api", &doc)]).unwrap_err().span,
        first.primary.span
    );
    assert!(!report.diagnostics.iter().any(|finding| matches!(
        finding.kind,
        Kind::ConflictingElision { .. } | Kind::MissingElision(_)
    )));
}

const SYNTHETIC_LIST: &str = "_Syntheticlist_tsmithy_dapi_hString";

#[test_case(true; "resource first")]
#[test_case(false; "inline collection first")]
fn rejects_synthetic_resource_target_in_public_ast(resource_first: bool) {
    let resource = format!("resource R {{properties: {{id: {SYNTHETIC_LIST}}} read: Get}}");
    let operation = "@readonly operation Get {output := {id: String}}";
    let declarations = if resource_first {
        [&resource, operation]
    } else {
        [operation, &resource]
    };
    let source = format!(
        "{HEADER}{}\nstructure View for R {{$id}}",
        declarations.join("\n")
    );
    let mut doc = parse_document(&source).unwrap();
    let operation_index = usize::from(resource_first) + 2;
    let StatementKind::Shape(operation) = &mut doc.statements[operation_index].kind else {
        panic!("expected Get")
    };
    let ShapeKind::Operation { properties, .. } = &mut operation.kind else {
        panic!("expected operation")
    };
    let OperationPropertyKind::Output(OperationIo::Inline(output)) = &mut properties[0].kind else {
        panic!("expected inline output")
    };
    let ShapeKind::Structure { members, .. } = &mut output.kind else {
        panic!("expected output structure")
    };
    let target = &mut members[0].target;
    *target = Target::List {
        span: target.span().unwrap().clone(),
        member: Box::new(target.clone()),
    };

    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none(), "{report:?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        finding.kind,
        Kind::UnknownTarget(format!("ns#{SYNTHETIC_LIST}"))
    );
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&source[finding.primary.span.clone()], SYNTHETIC_LIST);
    assert_eq!(assemble(&files).unwrap_err().span, finding.primary.span);
}

#[test]
fn json_resource_can_reference_explicit_synthetic_collection() {
    let json = r#"{"smithy":"2","shapes":{
        "ns#R":{"type":"resource","properties":{"id":{"target":"ns#_Syntheticlist_tsmithy_dapi_hString"}},"read":{"target":"ns#Get"}},
        "ns#Get":{"type":"operation","output":{"target":"ns#GetOutput"},"traits":{"smithy.api#readonly":{}}},
        "ns#GetOutput":{"type":"structure","members":{"id":{"target":"ns#_Syntheticlist_tsmithy_dapi_hString"}}},
        "ns#_Syntheticlist_tsmithy_dapi_hString":{"type":"list","member":{"target":"smithy.api#String"},"traits":{"smithy.api#synthetic":{}}}
    }}"#;
    let model = from_json_ast(json).unwrap();
    assert_eq!(
        model.shapes["ns#GetOutput"].members()[0].target,
        format!("ns#{SYNTHETIC_LIST}")
    );
    let files = to_idl_with_version(&model, Version::V2_1).unwrap();
    let document = parse_document(&files["ns.smithy"]).unwrap();
    assert_eq!(assemble(&[("ns", &document)]).unwrap(), model);
}

#[test_case("string R", Severity::Error; "wrong kind")]
#[test_case("@private resource R {}", Severity::Danger; "private across namespaces")]
#[test_case("@mixin @private resource Base {}\nresource R with [Base] {}", Severity::Danger; "inherited private resource")]
fn links_invalid_resource_declaration(body: &str, severity: Severity) {
    let source = format!("{HEADER}use other#R\nstructure S for R {{$id}}");
    let other = format!("$version: \"2.0\"\nnamespace other\n{body}");
    let api = parse_document(&source).unwrap();
    let data = parse_document(&other).unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("data", &data)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(finding.severity(), severity);
    assert_eq!(&source[finding.primary.span.clone()], "R");
    let related = finding.related.as_ref().unwrap();
    assert_eq!(related.source, "data");
    assert_eq!(&other[related.span.clone()], "R");
}

#[test_case("ns", "structure S for data#R {$id}", "identifiers", "@private string Key"; "cross namespace identifier")]
#[test_case("ns", "operation S {input := for data#R {$id}}", "identifiers", "@private string Key"; "cross namespace inline input")]
#[test_case(
    "ns", "@mixin structure Fields {id: String}\nstructure S for data#R with [Fields] {$id}", "properties",
    "@mixin @private structure Base {}\nstructure Key with [Base] {}";
    "cross namespace inherited private property"
)]
#[test_case("data", "structure S for data#R {$id}", "identifiers", "@private string Key"; "same namespace private target")]
fn checks_elided_target_visibility(namespace: &str, body: &str, role: &str, definition: &str) {
    let source = format!("namespace {namespace}\n{body}");
    let api = parse_document(&source).unwrap();
    let read = if role == "properties" {
        "read: Read"
    } else {
        ""
    };
    let data = parse_document(&format!(
        "namespace data\n{definition}\nresource R {{{role}: {{id: Key}} {read}}}\n\
         @readonly operation Read {{output := {{id: Key}}}}"
    ))
    .unwrap();
    let files = [("api", &api), ("data", &data)];
    if namespace == "data" {
        let model = assemble(&files).unwrap();
        assert_eq!(model.shapes["data#S"].members()[0].target, "data#Key");
    } else {
        let report = assemble_with_diagnostics(&files);
        assert!(report.model.is_none(), "{report:?}");
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(finding.kind, Kind::PrivateTarget("data#Key".into()));
        assert_eq!(finding.primary.source, "api");
        assert_eq!(&source[finding.primary.span.clone()], "$id");
        let binding = finding.related.as_ref().unwrap();
        assert_eq!(binding.source, "api");
        assert_eq!(&source[binding.span.clone()], "data#R");
        assert_eq!(assemble(&files).unwrap_err().span, finding.primary.span);
    }
}

#[test_case("structure S with [data#Fields] {$id}", "api", "$id"; "local elision from resource mixin")]
#[test_case("structure S with [data#Explicit] {$id}", "api", "$id"; "local elision from explicit parent target")]
#[test_case("structure S for data#R {id: data#Key}", "api", "data#Key"; "absolute resource bound explicit leaf")]
#[test_case("use data#Key\nstructure S for data#R {id: Key}", "api", "Key"; "imported resource bound explicit leaf")]
#[test_case("operation O {output := for data#R {id: data#Key} }", "api", "data#Key"; "resource bound explicit inline output")]
#[test_case("structure S {id: data#Key}", "api", "data#Key"; "unbound explicit leaf")]
#[test_case("structure S for data#R with [data#Fields] {id: data#Key}", "api", "data#Key"; "same private explicit and mixin target")]
#[test_case("structure S for data#R {id: data#Derived}", "api", "data#Derived"; "explicit leaf with inherited private trait")]
#[test_case("structure S with [data#Explicit] {id: data#Key}", "api", "data#Key"; "explicit override of private target")]
#[test_case("use data#Key\noperation O {input := with [data#Nested] {id: Key}}", "api", "Key"; "imported explicit override in inline input")]
#[test_case("structure S with [data#Fields] {}", "api", "data#Fields"; "inherited only from resource mixin")]
#[test_case("structure S with [data#Explicit] {}", "api", "data#Explicit"; "inherited only from explicit parent target")]
#[test_case("operation O {input := with [data#Nested] {$id}}", "api", "$id"; "nested mixin in inline input")]
#[test_case("structure S for data#R with [data#Fields] {$id}", "api", "$id"; "same private resource and mixin target")]
#[test_case("resource Empty {}\nstructure S for Empty with [data#Fields] {$id}", "api", "$id"; "private mixin target with no resource field")]
#[test_case("resource Empty {}\noperation O {input := for Empty with [data#Explicit] {$id}}", "api", "$id"; "private mixin target in inline input with no resource field")]
fn checks_effective_mixin_target_visibility(body: &str, file: &str, token: &str) {
    let api = format!("namespace api\n{body}");
    let data = "namespace data\n@private string Key\nresource R {identifiers: {id: Key}}\n\
                @mixin structure Fields for R {$id}\n@mixin structure Explicit {id: Key}\n\
                @mixin structure Nested with [Fields] {}\n\
                @mixin @private string Base\nstring Derived with [Base]";
    let api_doc = parse_document(&api).unwrap();
    let data_doc = parse_document(data).unwrap();
    let files = [("api", &api_doc), ("data", &data_doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none(), "{report:?}");
    let (finding, rest) = report.diagnostics.split_first().unwrap();
    let owner = if body.contains("operation") {
        "api#OInput"
    } else {
        "api#S"
    };
    let inherited = Kind::PrivateInheritedTarget {
        member: format!("{owner}$id"),
        target: "data#Key".into(),
    };
    assert_eq!(finding.primary.source, file);
    let source = if file == "api" { &api } else { data };
    assert_eq!(&source[finding.primary.span.clone()], token);
    if file == "api" {
        assert_eq!(finding.primary.span.start, api.rfind(token).unwrap());
    }
    if token == "$id" {
        assert_eq!(finding.kind, Kind::PrivateTarget("data#Key".into()));
        let related = finding.related.as_ref().unwrap();
        if body.contains("for data#R") {
            assert_eq!(related.source, "api");
            assert_eq!(&api[related.span.clone()], "data#R");
        } else {
            assert_eq!(related.source, "data");
            assert_eq!(related.span.start, data.find("Key").unwrap());
        }
        assert_eq!(rest, []);
    } else if token == "data#Fields" || token == "data#Explicit" {
        assert_eq!(finding.kind, inherited);
        assert_eq!(rest, []);
    } else {
        let target = if token == "Key" { "data#Key" } else { token };
        assert_eq!(finding.kind, Kind::UnknownTarget(target.into()));
        if body.contains("with [") {
            let [parent] = rest else { panic!("{report:?}") };
            assert_eq!(parent.kind, inherited);
        } else {
            assert_eq!(rest, []);
        }
    }
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, file);
    assert_eq!(error.span, finding.primary.span);
}

#[test_case("structure S for R {id: Key}"; "relative leaf")]
#[test_case("structure S for R {id: data#Key}"; "absolute leaf")]
#[test_case("structure S for R with [Fields] {id: Key}"; "agreeing mixin leaf")]
fn allows_explicit_private_targets_in_same_namespace(body: &str) {
    let api = parse_document(&format!("namespace data\n{body}")).unwrap();
    let data = parse_document(
        "namespace data\n@private string Key\nresource R {identifiers: {id: Key}}\n\
         @mixin structure Fields for R {$id}",
    )
    .unwrap();
    let model = assemble(&[("api", &api), ("data", &data)]).unwrap();
    assert_eq!(model.shapes["data#S"].members()[0].target, "data#Key");
}

#[test_case("identifiers: {id: Unknown}", &Kind::UnknownTarget("ns#Unknown".into()), "Unknown"; "unknown resource field")]
#[test_case("identifiers: {id: Integer}", &Kind::InvalidRelationship { property: "identifiers", target: "smithy.api#Integer".into() }, "Integer"; "wrong resource field kind")]
fn checks_recovered_mixin_target_visibility(field: &str, resource_error: &Kind, token: &str) {
    let api = format!("{HEADER}resource R {{{field}}}\nstructure S for R with [data#Keys] {{$id}}");
    let data = "namespace data\n@private string Key\n@mixin structure Keys {id: Key}";
    let api_doc = parse_document(&api).unwrap();
    let data_doc = parse_document(data).unwrap();
    let files = [("api", &api_doc), ("data", &data_doc)];
    let report = assemble_with_diagnostics(&files);
    let [privacy, resource] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(privacy.kind, Kind::PrivateTarget("data#Key".into()));
    assert_eq!(privacy.primary.source, "api");
    assert_eq!(&api[privacy.primary.span.clone()], "$id");
    let related = privacy.related.as_ref().unwrap();
    assert_eq!(related.source, "data");
    assert_eq!(related.span.start, data.find("Key").unwrap());
    assert_eq!(&data[related.span.clone()], "Key");
    assert_eq!(&resource.kind, resource_error);
    assert_eq!(resource.primary.source, "api");
    assert_eq!(&api[resource.primary.span.clone()], token);
    assert_eq!(assemble(&files).unwrap_err().span, privacy.primary.span);
}

#[test_case("structure S with [Unknown] {x: Missing}"; "named structure")]
#[test_case("operation O {input := with [Unknown] {x: Missing}}"; "inline input")]
fn reports_shape_resolution_before_buffered_parent_findings(body: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let [member, parent] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(member.kind, Kind::UnknownTarget("ns#Missing".into()));
    assert_eq!(parent.kind, Kind::UnknownTarget("ns#Unknown".into()));
    assert_eq!(&source[member.primary.span.clone()], "Missing");
    assert_eq!(&source[parent.primary.span.clone()], "Unknown");
    assert_eq!(assemble(&files).unwrap_err().span, member.primary.span);
}

#[test_case("structure S with [A B]", "B"; "two inherited targets")]
#[test_case("structure S with [B A]", "A"; "reversed inherited targets")]
#[test_case("structure S for R with [B]", "B"; "resource and mixin")]
#[test_case("operation O {input := for R with [B]", "B"; "inline input conflict")]
#[test_case("operation O {output := with [A B]", "B"; "inline output conflict")]
fn conflicting_sources_point_to_elision(header: &str, parent: &str) {
    let close = if header.starts_with("operation") {
        "}"
    } else {
        ""
    };
    let source = format!(
        "{HEADER}{header} {{ @required $id }}{close}\nresource R {{identifiers: {{id: String}}}}\n@mixin structure A {{id: String}}\n@mixin structure B {{id: Integer}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&finding.kind, Kind::ConflictingElision { member, first, second }
        if member == "id" && first != second && [first.as_str(), second.as_str()].contains(&"smithy.api#Integer"))
    );
    assert_eq!(&source[finding.primary.span.clone()], "$id");
    assert_eq!(
        &source[finding.related.as_ref().unwrap().span.clone()],
        parent
    );
}

#[test_case("with [A B]"; "unit and string mixins")]
#[test_case("for R with [A]"; "unit mixin and string resource identifier")]
fn reports_conflict_between_resolved_unit_and_string(clause: &str) {
    let source = format!(
        "{HEADER}@mixin structure A {{id: Unit}}\n\
         @mixin structure B {{id: String}}\n\
         resource R {{identifiers: {{id: String}}}}\n\
         structure S {clause} {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [conflict, invalid_unit] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        conflict.kind,
        Kind::ConflictingElision {
            member: "id".into(),
            first: "smithy.api#Unit".into(),
            second: "smithy.api#String".into(),
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "$id");
    assert_eq!(invalid_unit.kind, Kind::UnitTarget("ns#A$id".into()));
    assert_eq!(&source[invalid_unit.primary.span.clone()], "Unit");
    assert_eq!(assemble(&files).unwrap_err().span, conflict.primary.span);
}

#[test]
fn inherited_input_is_not_a_resource_elision_candidate() {
    let source = format!(
        "{HEADER}@mixin @input structure Base {{}}\n\
         structure Input with [Base] {{}}\n\
         resource R {{properties: {{id: Input}}}}\n\
         @mixin structure M {{id: String}}\n\
         structure S for R with [M] {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let [finding, unused] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        finding.kind,
        Kind::InvalidRelationship {
            property: "properties",
            target: "ns#Input".into()
        }
    );
    assert_eq!(unused.kind, Kind::InvalidResourceField("id".into()));
    assert_eq!(&source[finding.primary.span.clone()], "Input");
    assert_eq!(assemble(&files).unwrap_err().span, finding.primary.span);
}

#[test]
fn chained_inherited_input_is_not_a_resource_elision_candidate() {
    let source = format!(
        "{HEADER}@mixin @input structure Mark {{id: String}}\n\
         structure Input with [Mark] {{}}\n\
         resource A {{properties: {{id: Input}}}}\n\
         structure Derived for A with [Mark] {{$id}}\n\
         resource B {{properties: {{id: Derived}}}}\n\
         @mixin structure Fields {{id: String}}\n\
         structure S for B with [Fields] {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none(), "{report:?}");
    let error = assemble(&files).unwrap_err();
    assert_eq!(&source[error.span.clone()], "Input");
    assert_eq!(error.span, report.diagnostics[0].primary.span);
    assert!(report.diagnostics.iter().any(|finding| matches!(
        &finding.kind,
        Kind::InvalidRelationship { property: "properties", target }
            if target == "ns#Derived" && &source[finding.primary.span.clone()] == "Derived"
    )));
    assert!(!report.diagnostics.iter().any(|finding| matches!(
        finding.kind,
        Kind::ConflictingElision { .. } | Kind::MissingElision(_)
    )));
}

#[test]
fn recursive_resource_property_converges() {
    let doc = parse_document(&format!(
        "{HEADER}resource R {{properties: {{id: S}} read: Read}}\n\
         @readonly operation Read {{output := {{id: S}}}}\n\
         @mixin @sensitive structure Fields {{}}\n\
         structure S for R with [Fields] {{$id}}"
    ))
    .unwrap();
    let model = assemble(&[("api", &doc)]).unwrap();
    assert_eq!(model.shapes["ns#S"].members()[0].target, "ns#S");
    assert!(model.traits["ns#S"].contains_key("smithy.api#sensitive"));
}

#[test_case("", "$id"; "isolated cycle")]
#[test_case("@mixin structure B {x: String}\nstructure A with [B] {$x}\n", "$id"; "one unrelated elision")]
#[test_case("@mixin structure B {x: String}\nstructure A with [B] {$x}\nstructure C with [B] {$x}\n", "$id"; "two unrelated elisions")]
#[test_case("@mixin structure Base {}\nstructure A with [Base] {next: A}\n", "$id"; "unrelated stable recursion")]
#[test_case("structure A { x: Missing }\n", "Missing"; "earlier unknown target")]
#[test_case("structure A { x: Missing }\n@mixin structure B {x: String}\nstructure C with [B] {$x}\n", "Missing"; "earlier target with unrelated elision")]
fn inconsistent_marker_cycle_terminates(prefix: &str, first_span: &str) {
    let source = format!(
        "{HEADER}{prefix}@mixin @input structure Fields {{id: Integer}}\n\
         resource R {{identifiers: {{id: String}} properties: {{id: S}}}}\n\
         @mixin structure Provider for R {{$id}}\n\
         structure S with [Fields Provider] {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none(), "{report:?}");
    let finding = report
        .diagnostics
        .iter()
        .find(|d| d.kind == Kind::UnstableMixinTargets("ns#S".into()))
        .unwrap();
    assert_eq!(&source[finding.primary.span.clone()], "S");
    let first = &report.diagnostics[0];
    assert_eq!(&source[first.primary.span.clone()], first_span);
    assert!(
        matches!(
            (&first.kind, first_span),
            (Kind::UnknownTarget(target), "Missing") if target == "ns#Missing"
        ) || matches!(
            (&first.kind, first_span),
            (Kind::ConflictingElision { first, second, .. }, "$id")
                if first == "smithy.api#String" && second == "ns#S"
        )
    );
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, first.primary.span);
    assert_eq!(strict.message, first.kind.to_string());
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| matches!(d.kind, Kind::InvalidRelationship { .. }))
    );
}

#[test_case("", "", "next: A"; "explicit recursion")]
#[test_case("", "", "$other"; "downstream marker cycle")]
#[test_case("", "$unrelated", ""; "nonconflicting elision back to consumer")]
#[test_case("B C", "$fixed", ""; "persistent mixin conflict back to consumer")]
#[test_case("B C", "", ""; "persistent mixin conflict without elision")]
#[test_case("", "", ""; "plain consumer")]
fn unstable_marker_origin_ignores_consumers(
    mixins: &str,
    source_extra: &str,
    consumer_extra: &str,
) {
    let source = format!(
        "{HEADER}@mixin @input structure Fields {{id: Integer other: Integer}}\n\
         @mixin structure B {{fixed: String}}\n\
         @mixin structure C {{fixed: Integer}}\n\
         resource R {{identifiers: {{id: String other: String}} properties: {{id: S other: A}}}}\n\
         @mixin structure Provider for R {{$id}}\n\
         @mixin structure Other for R {{$other}}\n\
         resource Back {{properties: {{unrelated: A fixed: A}}}}\n\
         structure S for Back with [Fields Provider {mixins}] {{$id {source_extra}}}\n\
         structure A with [Fields Provider Other] {{$id {consumer_extra}}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let origins: Vec<_> = report
        .diagnostics
        .iter()
        .filter_map(|d| match &d.kind {
            Kind::UnstableMixinTargets(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(origins, ["ns#S"]);
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span.start, source.find("$id").unwrap());
    assert_eq!(strict.span, report.diagnostics[0].primary.span);
    assert_eq!(strict.message, report.diagnostics[0].kind.to_string());
}

#[test_case("A", "S", "", "ns#S"; "rejected consumer identifier")]
#[test_case("Integer", "S", "", "ns#S"; "rejected prelude identifier")]
#[test_case("String", "A", "", "ns#S"; "changing id cannot affect marker supplied through origin")]
#[test_case("String", "A", "@input", "ns#A"; "intermittently eligible consumer property closes cycle")]
fn unstable_origin_uses_only_eligible_resource_candidates(
    identifier: &str,
    property: &str,
    marker: &str,
    expected: &str,
) {
    let source = format!(
        "{HEADER}@mixin @input structure Fields {{origin: Integer}}\n\
         @mixin {marker} structure Extra {{id: Integer}}\n\
         resource R {{identifiers: {{origin: String, id: {identifier}}} properties: {{origin: S, id: {property}}}}}\n\
         @mixin structure Provider for R {{$origin $id}}\n\
         structure S with [Fields Extra Provider] {{$origin $id}}\n\
         structure A with [Fields Provider] {{$origin}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let origins: Vec<_> = report
        .diagnostics
        .iter()
        .filter_map(|d| match &d.kind {
            Kind::UnstableMixinTargets(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(origins, [expected]);
}

#[test_case("A", "namespace ns\nstructure A with [Fields Provider] {$id}", Some(Kind::NotAMixin("ns#A".into())); "non mixin")]
#[test_case("A", "namespace ns\n@mixin structure A with [Fields Provider A] {$id}", Some(Kind::MixinCycle("ns#A".into())); "cyclic mixin")]
#[test_case("data#A", "namespace data\n@private @mixin structure A with [ns#Fields ns#Provider] {$id}", Some(Kind::PrivateMixin("data#A".into())); "private mixin")]
#[test_case("Bridge", "namespace ns\n@mixin structure A with [Fields Provider] {$id}\n@mixin union Bridge with [A] {x: String}", Some(Kind::MixinKind("ns#Bridge".into())); "wrong kind bridge")]
#[test_case("A", "namespace ns\n@mixin structure A with [Fields Provider] {$id}", None; "accepted mixin closes cycle")]
fn marker_cycles_follow_accepted_parents(parent: &str, consumer: &str, rejected: Option<Kind>) {
    let source = format!(
        "{HEADER}@mixin @input structure Fields {{id: Integer}}\n\
         resource R {{identifiers: {{id: String}} properties: {{id: S}}}}\n\
         @mixin structure Provider for R {{$id}}\n\
         structure S with [Fields Provider {parent}] {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let other = parse_document(consumer).unwrap();
    let files = [("api", &doc), ("consumer", &other)];
    let report = assemble_with_diagnostics(&files);
    let (expected, name, text) = if let Some(kind) = rejected {
        assert!(
            report.diagnostics.iter().any(|d| d.kind == kind),
            "{report:?}"
        );
        ("ns#S", "S", source.as_str())
    } else {
        ("ns#A", "A", consumer)
    };
    let mut origins = report.diagnostics.iter().filter_map(|d| match &d.kind {
        Kind::UnstableMixinTargets(id) => Some((id.as_str(), &d.primary)),
        _ => None,
    });
    let (id, location) = origins.next().unwrap();
    assert_eq!(id, expected);
    assert_eq!(&text[location.span.clone()], name);
    assert!(origins.next().is_none());
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, report.diagnostics[0].primary.span);
    assert_eq!(strict.message, report.diagnostics[0].kind.to_string());
}

#[test_case("private"; "shadowed private")]
#[test_case("input"; "shadowed input")]
#[test_case("mixin"; "shadowed mixin")]
fn resource_candidates_use_the_application_file_scope(marker: &str) {
    let api = parse_document("namespace api\nstructure S for data#R {$id}").unwrap();
    let data =
        parse_document("namespace data\nresource R {identifiers: {id: Key}}\nstring Key").unwrap();
    let traits =
        parse_document(&format!("namespace tags\n@trait structure {marker} {{}}")).unwrap();
    let apply = parse_document(&format!(
        "namespace data\nuse tags#{marker}\napply Key @{marker}"
    ))
    .unwrap();
    let model = assemble(&[
        ("api", &api),
        ("data", &data),
        ("apply", &apply),
        ("tags", &traits),
    ])
    .unwrap();
    assert_eq!(model.shapes["api#S"].members()[0].target, "data#Key");
    assert!(model.traits["data#Key"].contains_key(&format!("tags#{marker}")));
}

#[test_case("data#A B"; "private first")]
#[test_case("B data#A"; "private last")]
#[test_case("data#A data#C"; "same private target twice")]
fn checks_each_elided_parent_target(parents: &str) {
    let api =
        format!("{HEADER}@mixin structure B {{id: Integer}}\nstructure S with [{parents}] {{$id}}");
    let doc = parse_document(&api).unwrap();
    let data = parse_document(
        "namespace data\n@private string Key\n@mixin structure A {id: Key}\n@mixin structure C {id: Key}",
    ).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc), ("data", &data)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(finding.kind, Kind::PrivateTarget("data#Key".into()));
    assert_eq!(&api[finding.primary.span.clone()], "$id");
}

#[test_case("structure S for R with [M] {$id}", "M"; "resource-bound consumer")]
#[test_case("structure S with [Keys M] {$id}", "M"; "elided mixin consumer")]
#[test_case("structure S with [M Keys] {$id}", "Keys"; "input supplies first target")]
#[test_case("structure S with [M Other Keys] {$id}", "Keys"; "input agrees with another provider")]
#[test_case("structure S with [Other Keys M] {$id}", "Keys"; "input after conflict")]
fn conflicting_elision_blocks_inherited_input_trait(consumer: &str, related: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}}}}\n\
         @mixin structure Keys for R {{$id}}\n\
         @mixin @input structure M {{id: Integer}}\n\
         @mixin structure Other {{id: Integer}}\n\
         {consumer}\nstructure View {{value: S}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(finding.kind, Kind::ConflictingElision { .. }));
    assert_eq!(&source[finding.primary.span.clone()], "$id");
    assert_eq!(
        &source[finding.related.as_ref().unwrap().span.clone()],
        related
    );
}

#[test_case("@streaming", &[]; "streaming keeps the index exemption")]
#[test_case("", &[Kind::MissingIndex("ns#S$data".into())]; "nonstreaming still requires an index")]
fn conflicting_elision_keeps_index_exemptions(marker: &str, remaining: &[Kind]) {
    let source = format!(
        "{HEADER}use smithy.protocols#idx\n\
         @mixin {marker} union M {{ id: String }}\n\
         @mixin union N {{ id: Integer }}\n\
         union U with [M N] {{ $id }}\n\
         structure S {{ @idx(1) id: String data: U }}"
    );
    let doc = parse_document(&source).unwrap();
    let idx = parse_document(include_str!("../../fixtures/indexes/idx.smithy")).unwrap();
    let files = [("idx", &idx), ("api", &doc)];
    let report = assemble_with_diagnostics(&files);
    let Some((finding, subsequent)) = report.diagnostics.split_first() else {
        panic!("{report:?}");
    };
    assert_eq!(
        finding.kind,
        Kind::ConflictingElision {
            member: "id".into(),
            first: "smithy.api#String".into(),
            second: "smithy.api#Integer".into(),
        }
    );
    assert_eq!(&source[finding.primary.span.clone()], "$id");
    assert!(
        subsequent.iter().map(|d| &d.kind).eq(remaining),
        "{report:?}"
    );
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, finding.primary.span);
    assert_eq!(strict.message, finding.kind.to_string());
}

#[test_case("structure S for R with [A] {$id}", None; "unresolved resource target")]
#[test_case("structure S with [U A] {$id}", None; "unresolved first parent")]
#[test_case("structure S with [A U] {$id}", None; "unresolved later parent")]
#[test_case("structure S with [U A A2] {$id}", None; "resolved parents agree")]
#[test_case("structure S with [U A B] {$id}", Some(("smithy.api#Integer", "B")); "resolved parents conflict")]
#[test_case("structure S for V with [U A] {$id}", Some(("ns#Key", "A")); "resolved parent conflicts with resource")]
#[test_case("@mixin structure L with [U] {id: String}\nstructure S with [L B] {$id}", Some(("smithy.api#Integer", "B")); "local resolved target inherited through failed parent")]
fn compares_only_resolved_targets(body: &str, conflict: Option<(&str, &str)>) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: Unknown}}}}
resource V {{identifiers: {{id: Key}}}}
string Key
@mixin structure U {{id: Unknown}}
@mixin structure A {{id: String}}
@mixin structure A2 {{id: String}}
@mixin structure B {{id: Integer}}
{body}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    assert!(report.diagnostics.iter().any(|d| matches!(
        &d.kind, Kind::UnknownTarget(target) if target == "ns#Unknown"
    )));
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| matches!(d.kind, Kind::MixinConflict(_))),
        "{report:?}"
    );
    let conflicts: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, Kind::ConflictingElision { .. }))
        .collect();
    if let Some((target, parent)) = conflict {
        let [finding] = conflicts.as_slice() else {
            panic!("{report:?}");
        };
        assert_eq!(
            finding.kind,
            Kind::ConflictingElision {
                member: "id".into(),
                first: "smithy.api#String".into(),
                second: target.into(),
            }
        );
        assert_eq!(&source[finding.primary.span.clone()], "$id");
        assert_eq!(
            &source[finding.related.as_ref().unwrap().span.clone()],
            parent
        );
    } else {
        assert!(conflicts.is_empty(), "{report:?}");
    }
}

#[test_case("with [M]"; "single mixin")]
#[test_case("with [Left Right]"; "transitive diamond")]
#[test_case("for R with [Left Right]"; "resource and diamond")]
#[test_case("for Empty with [Left]"; "resource lacks member")]
fn matches_explicit_mixin_target(clause: &str) {
    let base = parse_document(&format!(
        "{HEADER}string Key
resource R {{identifiers: {{id: Key}}}}
resource Empty {{}}
@mixin structure M for R {{$id}}
@mixin structure Left with [M] {{$id}}
@mixin structure Right with [M] {{}}"
    ))
    .unwrap();
    let load = |member: &str| {
        let source = format!("{HEADER}structure S {clause} {{before: String @required {member}}}");
        let doc = parse_document(&source).unwrap();
        assemble(&[("api", &doc), ("base", &base)]).unwrap()
    };
    let model = load("$id");
    assert_eq!(model, load("id: Key"));
    assert_eq!(model.shapes["ns#S"].members()[0].target, "ns#Key");
    assert!(model.traits["ns#S$id"].contains_key("smithy.api#required"));
}

#[test_case("for R"; "resource identifier")]
#[test_case("with [Fields]"; "inherited member")]
fn validates_elided_defaults(clause: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}}}}\n@mixin structure Fields {{id: String}}\nstructure S {clause} {{$id = 123\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(finding.kind, Kind::InvalidDefaultValue(_)));
    assert_eq!(&source[finding.primary.span.clone()], "123");
}
