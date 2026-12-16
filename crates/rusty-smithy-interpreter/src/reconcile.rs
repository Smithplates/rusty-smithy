use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::{Document, Shape, SpannedText};

use crate::{
    Declaration, Declarations, Diagnostic, DiagnosticKind as Kind, Emit, ResolvedShape,
    SourceRange, is_prelude_id, namespace, prelude, shapes,
};

#[derive(Default)]
pub(super) struct Index<'a> {
    /// First binding for lookup, including forward references.
    pub declarations: Declarations<'a>,
    /// Candidates by document, in source order, for file-local resolution.
    pub candidates: Vec<Vec<&'a Shape>>,
}

type Spellings<'a> = BTreeMap<String, (String, &'a str, &'a SpannedText)>;

fn check_case<'a, E>(
    spellings: &mut Spellings<'a>,
    spelling: &str,
    source: &'a str,
    name: &'a SpannedText,
    absolute: impl Fn(&str) -> String,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    let (first, file, original) = spellings
        .entry(spelling.to_ascii_lowercase())
        .or_insert_with(|| (spelling.into(), source, name));
    if first != spelling {
        emit(Diagnostic {
            kind: Kind::ShapeIdConflict(absolute(spelling), absolute(first)),
            primary: SourceRange::new(source, &name.span),
            related: Some(SourceRange::new(file, &original.span)),
        })?;
    }
    Ok(())
}

fn reserved(id: &str, namespace: &str, name: &str) -> Option<Kind> {
    if !namespace.eq_ignore_ascii_case("smithy.api") {
        return None;
    }
    if is_prelude_id(id) {
        return Some(Kind::DuplicateShape(id.into()));
    }
    if let Some(original) = prelude::matching_name(name) {
        return Some(Kind::ShapeIdConflict(
            id.into(),
            format!("smithy.api#{original}"),
        ));
    }
    (namespace == "smithy.api").then(|| Kind::ReservedNamespace(id.into()))
}

pub(super) fn index<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Index<'a>, E> {
    let mut index = Index::default();
    let mut roots = Spellings::new();
    let mut members = BTreeMap::new();
    let mut generated = BTreeSet::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        let mut local = BTreeMap::new();
        let mut candidates = Vec::new();
        for (shape, marker) in shapes(document) {
            let name = &shape.name;
            let id = format!("{namespace}#{}", name.value);
            let primary = || SourceRange::new(source, &name.span);
            if let Some(kind) = reserved(&id, namespace, &name.value) {
                emit(Diagnostic {
                    kind,
                    primary: primary(),
                    related: None,
                })?;
                continue;
            }
            let previous = local.get(&name.value).copied().or_else(|| {
                index
                    .declarations
                    .get(&id)
                    .filter(|_| marker.is_some() || generated.contains(&id))
                    .map(|d| (d.source, &d.shape.name))
            });
            if let Some((file, original)) = previous {
                emit(Diagnostic {
                    kind: Kind::DuplicateShape(id),
                    primary: primary(),
                    related: Some(SourceRange::new(file, &original.span)),
                })?;
                continue;
            }
            check_case(&mut roots, &id, source, name, str::to_owned, emit)?;
            if !shape.kind.members().is_empty() {
                let spellings = members.entry((namespace, &name.value)).or_default();
                for member in shape.kind.members() {
                    check_case(
                        spellings,
                        &member.name.value,
                        source,
                        &member.name,
                        |name| format!("{id}${name}"),
                        emit,
                    )?;
                }
            }
            if marker.is_some() {
                let _ = generated.insert(id.clone());
            }
            let _ = local.insert(&name.value, (source, name));
            let _ = index.declarations.entry(id).or_insert_with(|| Declaration {
                source,
                shape,
                inherited: BTreeMap::new(),
            });
            candidates.push(shape);
        }
        index.candidates.push(candidates);
    }
    Ok(index)
}

impl ResolvedShape {
    pub(super) fn is_equivalent(&self, other: &Self) -> bool {
        if self == other {
            return true;
        }
        // Only aggregate declaration order is incidental. Keep the original
        // vector intact for visitors, validation spans and serialization.
        if self.keyword() != other.keyword()
            || self.members().is_empty()
            || self.members().len() != other.members().len()
        {
            return false;
        }
        let targets: BTreeSet<_> = self
            .members()
            .iter()
            .map(|m| (&m.name, &m.target))
            .collect();
        other
            .members()
            .iter()
            .all(|m| targets.contains(&(&m.name, &m.target)))
    }
}
