use std::collections::BTreeMap;
use std::fmt::Write;

use rusty_smithy_ast::{EnumKind, SimpleType, Version};
use rusty_smithy_interpreter::{
    ENUM_VALUE, EntityRef, IDX, MemberIter, MetadataValue, Model, ModelVisitor, OperationRef,
    ResolvedOperation, Traits,
};

use crate::{Field, Fields, validate_for_write};

mod inline;

const METADATA_FILE: &str = "metadata.smithy";
// A hyphen cannot occur in a namespace, so this name cannot collide.
const METADATA_FALLBACK_FILE: &str = "model-metadata.smithy";

/// Write deterministic Smithy 2.0 documents, one per namespace and a separate
/// document when the model has metadata. The metadata filename is
/// `metadata.smithy`, or `model-metadata.smithy` if that name is taken.
///
/// # Errors
///
/// Returns an error if the model fails serialization validation.
pub fn to_idl(model: &Model) -> Result<BTreeMap<String, String>, String> {
    to_idl_with_version(model, Version::V2_0)
}

/// Write documents as in [`to_idl`], selecting the IDL version for every file.
/// Smithy 2.1 uses member indexes and inlines eligible synthetic collections.
/// Generated IDs can change on reload. Tagged values remain decoded.
///
/// # Errors
///
/// Returns an error if the model fails serialization validation.
pub fn to_idl_with_version(
    model: &Model,
    version: Version,
) -> Result<BTreeMap<String, String>, String> {
    validate_for_write(model)?;
    write_documents(model, version, None)
}

#[derive(Default)]
pub(crate) struct MemberApplies {
    pub before: Vec<(String, Traits)>,
    pub after: Vec<(String, Traits)>,
}

pub(crate) fn write_documents(
    model: &Model,
    version: Version,
    applies: Option<&MemberApplies>,
) -> Result<BTreeMap<String, String>, String> {
    let (header, inline) = match version {
        Version::V2_0 => ("$version: \"2.0\"\n\n", None),
        Version::V2_1 => ("$version: \"2.1\"\n\n", Some(inline::collections(model))),
    };
    let mut writer = IdlWriter {
        namespaces: BTreeMap::new(),
        metadata: Vec::new(),
        model,
        inline: inline.as_ref(),
        joint_assembly: applies.is_some(),
    };
    if let Some(applies) = applies {
        writer.member_applies(&applies.before)?;
    }
    model.visit_introduced_bindings(&mut writer)?;
    if let Some(applies) = applies {
        writer.member_applies(&applies.after)?;
    }
    let mut files = BTreeMap::new();
    for (namespace, mut shapes) in writer.namespaces {
        // Keep applies on their original side of the declaring shape.
        shapes.sort_by(|(left, _), (right, _)| crate::compare_ids(left, right));
        let mut file = format!("{header}namespace {namespace}\n");
        for (_, declaration) in shapes {
            file.push_str(&declaration);
        }
        drop(files.insert(format!("{namespace}.smithy"), file));
    }
    if !writer.metadata.is_empty() {
        crate::json::sort_metadata_keys(&mut writer.metadata);
        let mut metadata = header.to_owned();
        for (_, statement) in writer.metadata {
            metadata.push_str(&statement);
        }
        let filename = if files.contains_key(METADATA_FILE) {
            METADATA_FALLBACK_FILE
        } else {
            METADATA_FILE
        };
        drop(files.insert(filename.to_owned(), metadata));
    }
    Ok(files)
}

struct IdlWriter<'a> {
    namespaces: BTreeMap<&'a str, Vec<(&'a str, String)>>,
    metadata: Vec<(&'a str, String)>,
    model: &'a Model,
    inline: Option<&'a BTreeMap<&'a str, inline::Collection>>,
    joint_assembly: bool,
}

fn node_text(value: &MetadataValue) -> Result<String, String> {
    // Resolved JSON node syntax is also valid IDL; references stay quoted.
    serde_json::to_string(&crate::json::JsonNode::<false>(value)).map_err(|error| error.to_string())
}

fn write_applies<'a>(
    output: &mut String,
    target: &str,
    traits: impl IntoIterator<Item = (&'a String, &'a MetadataValue)>,
) -> Result<(), String> {
    for (key, value) in traits {
        writeln!(output, "apply {target} @{key}({})", node_text(value)?)
            .expect("writing to a String cannot fail");
    }
    Ok(())
}

fn write_traits<'a>(
    output: &mut String,
    indent: &str,
    traits: impl IntoIterator<Item = (&'a String, &'a MetadataValue)>,
    omit: Option<&str>,
) -> Result<(), String> {
    for (id, value) in traits {
        if Some(id.as_str()) == omit {
            continue;
        }
        writeln!(output, "{indent}@{id}({})", node_text(value)?)
            .expect("writing to a String cannot fail");
    }
    Ok(())
}

impl<'a> IdlWriter<'a> {
    fn member_applies(&mut self, applies: &'a [(String, Traits)]) -> Result<(), String> {
        for (target, traits) in applies {
            let (namespace, member) = target
                .split_once('#')
                .ok_or_else(|| format!("expected absolute member ID: {target}"))?;
            let (owner, _) = member
                .split_once('$')
                .ok_or_else(|| format!("expected member ID: {target}"))?;
            let mut statement = String::from("\n");
            write_applies(&mut statement, target, traits)?;
            self.namespaces
                .entry(namespace)
                .or_default()
                .push((owner, statement));
        }
        Ok(())
    }

    fn write_fields(
        &mut self,
        id: &'a str,
        keyword: &str,
        fields: Fields<'_>,
    ) -> Result<(), String> {
        let declaration = self.start_shape(id, keyword)?;
        declaration.push_str(" {\n");
        for (name, field) in fields {
            write!(declaration, "    {name}: ").expect("writing to a String cannot fail");
            match field {
                Field::Version(value) => {
                    declaration.push_str(&serde_json::to_string(value).map_err(|e| e.to_string())?);
                }
                Field::Rename(entries) => declaration
                    .push_str(&serde_json::to_string(entries).map_err(|e| e.to_string())?),
                Field::Named(entries) => {
                    declaration.push_str("{\n");
                    for (key, target) in entries {
                        writeln!(declaration, "        {key}: {target}")
                            .expect("writing to a String cannot fail");
                    }
                    declaration.push_str("    }");
                }
                Field::Target(target) => declaration.push_str(target),
                Field::Targets(ids) => {
                    declaration.push_str("[\n");
                    for target in ids {
                        writeln!(declaration, "        {target}")
                            .expect("writing to a String cannot fail");
                    }
                    declaration.push_str("    ]");
                }
            }
            declaration.push('\n');
        }
        declaration.push_str("}\n");
        Ok(())
    }

    fn start_shape(&mut self, id: &'a str, keyword: &str) -> Result<&mut String, String> {
        let (namespace, name) = id
            .split_once('#')
            .ok_or_else(|| format!("expected absolute shape ID: {id}"))?;
        let shapes = self.namespaces.entry(namespace).or_default();
        let mut declaration = String::from("\n");
        write_traits(&mut declaration, "", self.model.introduced_traits(id), None)?;
        write!(declaration, "{keyword} {name}").expect("writing to a String cannot fail");
        if let Some(parents) = self.model.mixins.get(id) {
            write!(declaration, " with [{}]", parents.join(", "))
                .expect("writing to a String cannot fail");
        }
        shapes.push((name, declaration));
        Ok(&mut shapes.last_mut().expect("just pushed a declaration").1)
    }
}

impl<'a> ModelVisitor<'a> for IdlWriter<'a> {
    type Error = String;

    fn visit_metadata(&mut self, key: &'a str, value: &MetadataValue) -> Result<(), Self::Error> {
        let quoted = serde_json::to_string(key).map_err(|error| error.to_string())?;
        let value = node_text(value)?;
        self.metadata
            .push((key, format!("metadata {quoted} = {value}\n")));
        Ok(())
    }

    fn visit_simple(&mut self, id: &'a str, kind: SimpleType) -> Result<(), Self::Error> {
        self.start_shape(id, kind.keyword())?.push('\n');
        Ok(())
    }

    fn visit_operation_bindings(
        &mut self,
        id: &'a str,
        operation: OperationRef<'a>,
        _effective: &ResolvedOperation,
    ) -> Result<(), Self::Error> {
        self.write_fields(id, "operation", crate::operation_fields(operation))
    }

    fn visit_entity(&mut self, id: &'a str, entity: EntityRef<'a>) -> Result<(), Self::Error> {
        self.write_fields(id, entity.keyword(), crate::entity_fields(entity))
    }

    fn visit_aggregate(
        &mut self,
        id: &'a str,
        keyword: &'static str,
        members: MemberIter<'a>,
    ) -> Result<(), Self::Error> {
        let model = self.model;
        let inline = self.inline;
        if inline.is_some_and(|collections| collections.contains_key(id)) {
            return Ok(());
        }
        let joint_assembly = self.joint_assembly;
        let declaration = self.start_shape(id, keyword)?;
        let assignment = EnumKind::from_keyword(keyword).map(|_| ENUM_VALUE);
        let mut applications = String::new();
        declaration.push_str(" {\n");
        if model.mixins.contains_key(id) {
            for (member, _) in members
                .clone()
                .filter(|(member, _)| model.is_inherited_member(id, &member.name))
            {
                let target = format!("{id}${}", member.name);
                write_applies(&mut applications, &target, model.introduced_traits(&target))?;
            }
        }
        for (member, traits) in members.declarations() {
            if model.is_inherited_member(id, &member.name) && assignment.is_some() {
                writeln!(declaration, "    {}", member.name)
                    .expect("writing to a String cannot fail");
                continue;
            }
            // Validation restricts idx to structure and union members. Inherited
            // overrides stay on the explicit applications above.
            let index = match inline.and(traits).and_then(|traits| traits.get(IDX)) {
                Some(MetadataValue::Number(value)) => Some(value),
                _ => None,
            };
            write_traits(
                declaration,
                "    ",
                traits.into_iter().flatten(),
                assignment.or(index.map(|_| IDX)),
            )?;
            declaration.push_str("    ");
            if let Some(index) = index {
                write!(declaration, "{index}. ").expect("writing to a String cannot fail");
            }
            declaration.push_str(&member.name);
            if let Some(key) = assignment {
                if let Some(value) = traits.and_then(|t| t.get(key)) {
                    if !model.is_inferred_enum_value(&format!("{id}${}", member.name)) {
                        write!(declaration, " = {}", node_text(value)?)
                            .expect("writing to a String cannot fail");
                    }
                } else if keyword != "enum" && !joint_assembly {
                    return Err(format!("missing enum value for {id}${}", member.name));
                }
            } else {
                declaration.push_str(": ");
                declaration.push_str(
                    inline
                        .and_then(|collections| collections.get(member.target.as_str()))
                        .map_or(&member.target, |collection| &collection.syntax),
                );
            }
            declaration.push('\n');
        }
        declaration.push_str("}\n");
        declaration.push_str(&applications);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rusty_smithy_ast::SimpleType;
    use rusty_smithy_interpreter::{MetadataValue, Model, ResolvedMember, ResolvedShape};
    use test_case::test_case;

    use super::to_idl;

    #[test]
    fn groups_namespaces_and_preserves_member_order_and_absolute_targets() {
        let model = Model {
            shapes: BTreeMap::from([
                (
                    "example#Zulu".to_owned(),
                    ResolvedShape::Structure(vec![
                        ResolvedMember {
                            name: "last".to_owned(),
                            target: "example.other#Target".to_owned(),
                        },
                        ResolvedMember {
                            name: "first".to_owned(),
                            target: "smithy.api#String".to_owned(),
                        },
                        ResolvedMember {
                            name: "again".to_owned(),
                            target: "example#Zulu".to_owned(),
                        },
                    ]),
                ),
                ("example#Alpha".to_owned(), ResolvedShape::Structure(vec![])),
                (
                    "example.other#Target".to_owned(),
                    ResolvedShape::Simple(SimpleType::String),
                ),
            ]),
            ..Model::default()
        };
        let files = to_idl(&model).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            files["example.smithy"],
            concat!(
                "$version: \"2.0\"\n\nnamespace example\n\n",
                "structure Alpha {\n}\n\nstructure Zulu {\n",
                "    last: example.other#Target\n    first: smithy.api#String\n",
                "    again: example#Zulu\n}\n",
            )
        );
        assert_eq!(
            files["example.other.smithy"],
            "$version: \"2.0\"\n\nnamespace example.other\n\nstring Target\n"
        );
    }

    #[test]
    fn writes_metadata_without_losing_number_lexemes_or_string_escapes() {
        let model = Model {
            metadata: BTreeMap::from([
                (
                    "z".to_owned(),
                    MetadataValue::Object(BTreeMap::from([
                        ("b".to_owned(), MetadataValue::Array(vec![])),
                        ("a".to_owned(), MetadataValue::Object(BTreeMap::new())),
                    ])),
                ),
                (
                    "key\n\"".to_owned(),
                    MetadataValue::Array(vec![
                        MetadataValue::String("💧\0\r\n\"\\smithy.api#String".to_owned()),
                        MetadataValue::Number("123456789012345678901234567890.00E+9999".to_owned()),
                        MetadataValue::Boolean(false),
                        MetadataValue::Null,
                    ]),
                ),
            ]),
            ..Model::default()
        };
        let files = to_idl(&model).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files["metadata.smithy"],
            concat!(
                "$version: \"2.0\"\n\n",
                r#"metadata "key\n\"" = ["💧\u0000\r\n\"\\smithy.api#String","#,
                "123456789012345678901234567890.00E+9999,false,null]\n",
                "metadata \"z\" = {\"a\":{},\"b\":[]}\n",
            )
        );
    }

    #[test]
    fn keeps_the_metadata_namespace_file_when_metadata_is_present() {
        let model = Model {
            shapes: BTreeMap::from([(
                "metadata#Example".to_owned(),
                ResolvedShape::Simple(SimpleType::String),
            )]),
            metadata: BTreeMap::from([("example".to_owned(), MetadataValue::Boolean(true))]),
            ..Model::default()
        };
        let files = to_idl(&model).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            files["metadata.smithy"],
            "$version: \"2.0\"\n\nnamespace metadata\n\nstring Example\n"
        );
        assert_eq!(
            files["model-metadata.smithy"],
            "$version: \"2.0\"\n\nmetadata \"example\" = true\n"
        );
    }

    #[test_case("01"; "leading zero")]
    #[test_case("1e+"; "missing exponent")]
    #[test_case("0\nmetadata extra = true"; "injected statement")]
    fn rejects_invalid_number_lexemes(number: &str) {
        let model = Model {
            metadata: BTreeMap::from([(
                "example".to_owned(),
                MetadataValue::Number(number.to_owned()),
            )]),
            ..Model::default()
        };
        assert!(to_idl(&model).is_err(), "{number:?}");
    }
}
