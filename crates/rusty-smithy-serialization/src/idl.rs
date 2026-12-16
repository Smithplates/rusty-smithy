use std::collections::BTreeMap;
use std::fmt::Write;

use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{MetadataValue, Model, ModelVisitor, ResolvedMember};

use crate::validate_model;

const HEADER: &str = "$version: \"2.0\"\n\n";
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
    validate_model(model)?;
    let mut writer = IdlWriter::default();
    model.visit(&mut writer)?;
    let mut files = BTreeMap::new();
    for (namespace, mut shapes) in writer.namespaces {
        // Java ShapeId.compareTo folds ASCII case, then breaks ties by spelling.
        shapes.sort_unstable_by(|(left, _), (right, _)| {
            left.bytes()
                .map(|b| b.to_ascii_lowercase())
                .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
                .then_with(|| left.cmp(right))
        });
        let mut file = format!("{HEADER}namespace {namespace}\n");
        for (_, declaration) in shapes {
            file.push_str(&declaration);
        }
        drop(files.insert(format!("{namespace}.smithy"), file));
    }
    if !writer.metadata.is_empty() {
        crate::json::sort_metadata_keys(&mut writer.metadata);
        let mut metadata = HEADER.to_owned();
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

#[derive(Default)]
struct IdlWriter<'a> {
    namespaces: BTreeMap<&'a str, Vec<(&'a str, String)>>,
    metadata: Vec<(&'a str, String)>,
}

impl<'a> IdlWriter<'a> {
    fn start_shape(&mut self, id: &'a str, keyword: &str) -> Result<&mut String, String> {
        let (namespace, name) = id
            .split_once('#')
            .ok_or_else(|| format!("expected absolute shape ID: {id}"))?;
        let shapes = self.namespaces.entry(namespace).or_default();
        shapes.push((name, format!("\n{keyword} {name}")));
        Ok(&mut shapes.last_mut().expect("just pushed a declaration").1)
    }
}

impl<'a> ModelVisitor<'a> for IdlWriter<'a> {
    type Error = String;

    fn visit_metadata(&mut self, key: &'a str, value: &MetadataValue) -> Result<(), Self::Error> {
        let quoted = serde_json::to_string(key).map_err(|error| error.to_string())?;
        // Resolved JSON node syntax is also valid IDL; references stay quoted.
        let value = serde_json::to_string(&crate::json::JsonMetadata::<false>(value))
            .map_err(|error| error.to_string())?;
        self.metadata
            .push((key, format!("metadata {quoted} = {value}\n")));
        Ok(())
    }

    fn visit_simple(&mut self, id: &'a str, kind: SimpleType) -> Result<(), Self::Error> {
        self.start_shape(id, kind.keyword())?.push('\n');
        Ok(())
    }

    fn visit_structure(
        &mut self,
        id: &'a str,
        members: &[ResolvedMember],
    ) -> Result<(), Self::Error> {
        let declaration = self.start_shape(id, "structure")?;
        declaration.push_str(" {\n");
        for member in members {
            writeln!(declaration, "    {}: {}", member.name, member.target)
                .expect("writing to a String cannot fail");
        }
        declaration.push_str("}\n");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rusty_smithy_ast::SimpleType;
    use rusty_smithy_interpreter::{MetadataValue, Model, ResolvedMember, ResolvedShape};

    use super::to_idl;

    #[test]
    fn groups_namespaces_and_preserves_member_order_and_absolute_targets() {
        let model = Model {
            metadata: BTreeMap::new(),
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
            shapes: BTreeMap::new(),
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

    #[test]
    fn rejects_invalid_number_lexemes() {
        for number in ["01", "1e+", "0\nmetadata extra = true"] {
            let model = Model {
                shapes: BTreeMap::new(),
                metadata: BTreeMap::from([(
                    "example".to_owned(),
                    MetadataValue::Number(number.to_owned()),
                )]),
            };
            assert!(to_idl(&model).is_err(), "{number:?}");
        }
    }
}
